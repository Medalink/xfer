use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use xxhash_rust::xxh3::Xxh3;

#[cfg(unix)]
use crate::error::is_unsupported;
use crate::error::{CopyError, Side, is_already_exists};
use crate::scan::{mtime_ns, ns_to_system_time};

pub const SMALL_MAX: u64 = 8 * 1024 * 1024;
pub const CHUNK: usize = 16 * 1024 * 1024;
const READ_AHEAD: usize = 4;
const CHECKPOINT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const CHECKPOINT_EVERY: Duration = Duration::from_secs(30);
const HASH_CHUNK: usize = 4 * 1024 * 1024;

pub type Hash = [u8; 16];

/// What the engine lends a copy: stop requests, progress, bandwidth and durable watermarks.
pub trait Hooks: Sync {
    fn should_stop(&self) -> bool;
    fn progress(&self, bytes: u64);
    /// `bytes` came off the source in `took`: one chunk of a large file, or one whole small file.
    fn read_done(&self, bytes: u64, took: Duration);
    /// `bytes` went to the destination in `took`: one chunk of a large file, or one whole small file.
    fn write_done(&self, bytes: u64, took: Duration);
    fn throttle(&self, bytes: u64);
    fn checkpoint(&self, watermark: u64);
    fn resumed(&self, watermark: u64, from: u64);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    CreateNew,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    Done { hash: Option<Hash> },
    Taken,
}

#[derive(Debug, Clone, Copy)]
pub struct LargeData {
    pub hash: Option<Hash>,
    pub resumed_from: u64,
}

thread_local! {
    static SMALL_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn digest(hasher: &Xxh3) -> Hash {
    hasher.digest128().to_le_bytes()
}

fn open_source(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0800_0000);
    }
    options.open(path)
}

fn existing_is_prefix_of(dst: &Path, content: &[u8]) -> Result<bool, CopyError> {
    let meta = fs::symlink_metadata(dst).map_err(CopyError::dest)?;
    if !meta.is_file() || meta.len() > content.len() as u64 {
        return Ok(false);
    }
    let existing = fs::read(dst).map_err(CopyError::dest)?;
    Ok(content.starts_with(&existing))
}

fn write_whole(
    mut file: File,
    content: &[u8],
    mtime: std::time::SystemTime,
    durable: bool,
) -> Result<(), CopyError> {
    file.write_all(content).map_err(CopyError::dest)?;
    file.set_modified(mtime).map_err(CopyError::dest)?;
    if durable {
        file.sync_all().map_err(CopyError::dest)?;
    }
    Ok(())
}

/// Copies one file of at most `SMALL_MAX` bytes in one write.
pub fn copy_small(
    src: &Path,
    dst: &Path,
    part: &Path,
    mode: Mode,
    want_hash: bool,
    durable: bool,
    hooks: &dyn Hooks,
) -> Result<Placed, CopyError> {
    SMALL_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        let read_started = Instant::now();
        let mut file = open_source(src).map_err(CopyError::source)?;
        let meta = file.metadata().map_err(CopyError::source)?;
        Read::by_ref(&mut file)
            .take(SMALL_MAX + 1)
            .read_to_end(&mut buf)
            .map_err(CopyError::source)?;
        drop(file);
        if buf.len() as u64 > SMALL_MAX {
            return Err(CopyError::SourceChanged);
        }
        hooks.read_done(buf.len() as u64, read_started.elapsed());
        hooks.throttle(buf.len() as u64);
        let mtime = meta.modified().map_err(CopyError::source)?;
        let hash = want_hash.then(|| xxhash_rust::xxh3::xxh3_128(&buf).to_le_bytes());
        let write_started = Instant::now();
        let placed = match mode {
            Mode::CreateNew => create_small(dst, &buf, mtime, durable)?,
            Mode::Replace => {
                let file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(part)
                    .map_err(CopyError::dest)?;
                write_whole(file, &buf, mtime, durable)?;
                fs::rename(part, dst).map_err(CopyError::dest)?;
                true
            }
        };
        if placed {
            hooks.write_done(buf.len() as u64, write_started.elapsed());
            hooks.progress(buf.len() as u64);
            Ok(Placed::Done { hash })
        } else {
            Ok(Placed::Taken)
        }
    })
}

fn create_small(
    dst: &Path,
    content: &[u8],
    mtime: std::time::SystemTime,
    durable: bool,
) -> Result<bool, CopyError> {
    match OpenOptions::new().write(true).create_new(true).open(dst) {
        Ok(file) => {
            write_whole(file, content, mtime, durable)?;
            Ok(true)
        }
        Err(err) if is_already_exists(&err) || err.kind() == io::ErrorKind::PermissionDenied => {
            if fs::symlink_metadata(dst).is_err() {
                return Err(CopyError::dest(err));
            }
            if !existing_is_prefix_of(dst, content)? {
                return Ok(false);
            }
            let file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(dst)
                .map_err(CopyError::dest)?;
            write_whole(file, content, mtime, durable)?;
            Ok(true)
        }
        Err(err) => Err(CopyError::dest(err)),
    }
}

fn open_part(part: &Path, resume: u64) -> io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.attributes(windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN);
    }
    let existing = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if resume == 0 || existing < resume {
        options.truncate(true);
        return options.open(part).map(|f| (f, 0));
    }
    let file = options.open(part)?;
    file.set_len(resume)?;
    let mut file = file;
    file.seek(SeekFrom::Start(resume))?;
    Ok((file, resume))
}

fn hash_prefix(
    src: &mut File,
    bytes: u64,
    abort: &AtomicBool,
    hasher: &mut Xxh3,
) -> io::Result<()> {
    src.seek(SeekFrom::Start(0))?;
    let mut remaining = bytes;
    let mut buf = vec![0u8; HASH_CHUNK];
    while remaining > 0 {
        if abort.load(Ordering::Relaxed) {
            return Ok(());
        }
        let want = buf
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        src.read_exact(&mut buf[..want])?;
        hasher.update(&buf[..want]);
        remaining -= want as u64;
    }
    Ok(())
}

struct ReadAhead {
    src: File,
    start: u64,
    end: u64,
    hasher: Option<Xxh3>,
}

fn read_ahead(
    job: ReadAhead,
    chunks: &mpsc::SyncSender<Vec<u8>>,
    spare: &mpsc::Receiver<Vec<u8>>,
    abort: &AtomicBool,
    hooks: &dyn Hooks,
) -> io::Result<Option<Hash>> {
    let ReadAhead {
        mut src,
        start,
        end,
        mut hasher,
    } = job;
    match hasher.as_mut() {
        Some(h) if start > 0 => hash_prefix(&mut src, start, abort, h)?,
        _ => {
            src.seek(SeekFrom::Start(start))?;
        }
    }
    let mut position = start;
    while position < end && !abort.load(Ordering::Relaxed) {
        let want = usize::try_from(end - position).map_or(CHUNK, |r| r.min(CHUNK));
        let mut buf = spare.try_recv().unwrap_or_default();
        buf.resize(want, 0);
        let started = Instant::now();
        src.read_exact(&mut buf)?;
        hooks.read_done(want as u64, started.elapsed());
        if let Some(h) = hasher.as_mut() {
            h.update(&buf);
        }
        position += want as u64;
        if chunks.send(buf).is_err() {
            break;
        }
    }
    Ok(hasher.as_ref().map(digest))
}

pub struct LargeArgs<'a> {
    pub src: &'a Path,
    pub part: &'a Path,
    pub size: u64,
    pub mtime_ns: i64,
    pub resume: u64,
    pub want_hash: bool,
    pub hooks: &'a dyn Hooks,
}

/// Writes the part file sequentially in 16 MiB chunks from `resume`, with a reader thread ahead of the writer.
pub fn copy_large_data(args: &LargeArgs<'_>) -> Result<LargeData, CopyError> {
    let src = open_source(args.src).map_err(CopyError::source)?;
    let meta = src.metadata().map_err(CopyError::source)?;
    if meta.len() != args.size || mtime_ns(&meta) != args.mtime_ns {
        return Err(CopyError::SourceChanged);
    }
    let (mut out, resumed_from) = open_part(args.part, args.resume).map_err(CopyError::dest)?;
    crate::check_invariant!(
        args.resume <= args.size && (resumed_from == 0 || resumed_from == args.resume),
        "copy.resume_offset",
        "resume {} of {} bytes continued from {resumed_from}",
        args.resume,
        args.size
    );
    if args.resume > 0 {
        args.hooks.resumed(args.resume, resumed_from);
    }
    let abort = AtomicBool::new(false);
    let (chunk_tx, chunk_rx) = mpsc::sync_channel::<Vec<u8>>(READ_AHEAD);
    let (spare_tx, spare_rx) = mpsc::channel::<Vec<u8>>();
    let reader_job = ReadAhead {
        src,
        start: resumed_from,
        end: args.size,
        hasher: args.want_hash.then(Xxh3::new),
    };
    let hooks = args.hooks;
    let outcome = std::thread::scope(|scope| {
        let abort_ref = &abort;
        let reader =
            scope.spawn(move || read_ahead(reader_job, &chunk_tx, &spare_rx, abort_ref, hooks));
        let written = write_chunks(&mut out, resumed_from, &chunk_rx, &spare_tx, hooks);
        abort.store(true, Ordering::Relaxed);
        drop(chunk_rx);
        let read = reader
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("reader thread panicked")));
        (written, read)
    });
    let (written, read) = outcome;
    let position = written?;
    let hash = read.map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            CopyError::SourceChanged
        } else {
            CopyError::source(err)
        }
    })?;
    if position != args.size {
        return Err(CopyError::SourceChanged);
    }
    out.sync_data().map_err(CopyError::dest)?;
    out.set_modified(ns_to_system_time(args.mtime_ns))
        .map_err(CopyError::dest)?;
    Ok(LargeData { hash, resumed_from })
}

fn write_chunks(
    out: &mut File,
    start: u64,
    chunks: &mpsc::Receiver<Vec<u8>>,
    spare: &mpsc::Sender<Vec<u8>>,
    hooks: &dyn Hooks,
) -> Result<u64, CopyError> {
    let mut position = start;
    let mut since_bytes = 0u64;
    let mut since_time = Instant::now();
    while let Ok(chunk) = chunks.recv() {
        hooks.throttle(chunk.len() as u64);
        let started = Instant::now();
        out.write_all(&chunk).map_err(CopyError::dest)?;
        let len = chunk.len() as u64;
        hooks.write_done(len, started.elapsed());
        position += len;
        since_bytes += len;
        hooks.progress(len);
        let _ = spare.send(chunk);
        let stop = hooks.should_stop();
        if stop || since_bytes >= CHECKPOINT_BYTES || since_time.elapsed() >= CHECKPOINT_EVERY {
            out.sync_data().map_err(CopyError::dest)?;
            hooks.checkpoint(position);
            since_bytes = 0;
            since_time = Instant::now();
        }
        if stop {
            return Err(CopyError::Stopped);
        }
    }
    Ok(position)
}

/// Streams a file through xxh3-128, checking `hooks` between chunks.
pub fn hash_file(path: &Path, side: Side, hooks: &dyn Hooks) -> Result<Hash, CopyError> {
    let wrap = |err| CopyError::Io { err, side };
    let mut file = open_source(path).map_err(wrap)?;
    let mut hasher = Xxh3::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        if hooks.should_stop() {
            return Err(CopyError::Stopped);
        }
        let n = file.read(&mut buf).map_err(wrap)?;
        if n == 0 {
            return Ok(digest(&hasher));
        }
        hasher.update(&buf[..n]);
    }
}

/// Moves a finished part file into place. `Ok(false)` means the name was taken and nothing moved.
pub fn place_part(part: &Path, dst: &Path, mode: Mode) -> Result<bool, CopyError> {
    match mode {
        Mode::CreateNew => match rename_noreplace(part, dst) {
            Ok(()) => {}
            Err(err) if is_already_exists(&err) => return Ok(false),
            Err(err) => return Err(CopyError::dest(err)),
        },
        Mode::Replace => fs::rename(part, dst).map_err(CopyError::dest)?,
    }
    unhide(dst).map_err(CopyError::dest)?;
    Ok(true)
}

#[cfg(windows)]
fn long_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let text = String::from_utf16_lossy(&wide);
    if wide.len() >= 240 && !text.starts_with("\\\\?\\") && path.is_absolute() {
        let prefixed = match text.strip_prefix("\\\\") {
            Some(unc) => format!("\\\\?\\UNC\\{unc}"),
            None => format!("\\\\?\\{text}"),
        };
        wide = prefixed.encode_utf16().collect();
    }
    wide.push(0);
    wide
}

#[cfg(windows)]
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (f, t) = (long_wide(from), long_wide(to));
    // SAFETY: both buffers are NUL-terminated UTF-16 that outlive the call.
    let ok = unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn unhide(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, SetFileAttributesW};
    let wide = long_wide(path);
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call.
    let ok = unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn unhide(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

#[cfg(unix)]
fn check_then_rename(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    fs::rename(from, to)
}

#[cfg(target_os = "linux")]
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (c_path(from)?, c_path(to)?);
    // SAFETY: both pointers are NUL-terminated C strings that outlive the call.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            f.as_ptr(),
            libc::AT_FDCWD,
            t.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if is_unsupported(&err) {
        return check_then_rename(from, to);
    }
    Err(err)
}

#[cfg(target_os = "macos")]
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (c_path(from)?, c_path(to)?);
    // SAFETY: both pointers are NUL-terminated C strings that outlive the call.
    let rc = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if is_unsupported(&err) {
        return check_then_rename(from, to);
    }
    Err(err)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    check_then_rename(from, to)
}

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why a Windows or SMB destination cannot hold a file called `name`, if it cannot.
pub fn name_problem(name: &OsStr) -> Option<String> {
    let text = name.to_string_lossy();
    if text
        .chars()
        .any(|c| c.is_control() || "<>:\"|?*".contains(c))
    {
        return Some(format!(
            "the destination cannot hold the character in {text:?}"
        ));
    }
    if text.ends_with('.') || text.ends_with(' ') {
        return Some(format!(
            "{text:?} ends in a dot or a space, which Windows shares reject"
        ));
    }
    let stem = text
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Some(format!("{text:?} is a reserved Windows device name"));
    }
    None
}
