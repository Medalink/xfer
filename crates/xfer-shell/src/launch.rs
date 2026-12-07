use std::fs::{self, OpenOptions};
use std::io::Write;
use std::iter::repeat_n;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, E_FAIL, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::core::{Error, PCWSTR, PWSTR, Result};

const BACKSLASH: u16 = 0x5C;
const QUOTE: u16 = 0x22;
const EXE_NAME: &str = "xfer.exe";
const LIST_ATTEMPTS: u32 = 16;

static MODULE_ANCHOR: u8 = 0;

#[derive(Clone, Copy)]
pub(crate) enum Transfer {
    Copy,
    Move,
}

impl Transfer {
    fn flag(self) -> &'static str {
        match self {
            Self::Copy => "--copy",
            Self::Move => "--move",
        }
    }
}

pub(crate) fn hand_off(sources: &[String], dest: &str, transfer: Transfer) -> Result<()> {
    let exe = sibling_exe()?;
    let list = write_list_file(sources)?;
    let started = spawn(&exe, &list, dest, transfer);
    if started.is_err() {
        let _ = fs::remove_file(&list);
    }
    started
}

fn sibling_exe() -> Result<Vec<u16>> {
    let mut module = HMODULE::default();
    // SAFETY: the address is a static inside this DLL, FROM_ADDRESS resolves it to the DLL's module, and
    // UNCHANGED_REFCOUNT means there is no handle to release.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(std::ptr::from_ref(&MODULE_ANCHOR).cast()),
            &mut module,
        )?;
    }
    let mut buffer = vec![0u16; 1024];
    let len = loop {
        // SAFETY: `module` is this DLL's module handle and `buffer` is writable for its length.
        let len = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
        if len == 0 {
            return Err(Error::from_thread());
        }
        if len < buffer.len() {
            break len;
        }
        if buffer.len() >= 65536 {
            return Err(E_FAIL.into());
        }
        buffer.resize(buffer.len() * 2, 0);
    };
    let dll = &buffer[..len];
    let dir_len = dll
        .iter()
        .rposition(|&unit| unit == BACKSLASH)
        .ok_or_else(|| Error::from(E_FAIL))?;
    let mut exe = dll[..=dir_len].to_vec();
    exe.extend(EXE_NAME.encode_utf16());
    Ok(exe)
}

fn write_list_file(sources: &[String]) -> Result<PathBuf> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let text: String = sources.iter().map(|source| format!("{source}\n")).collect();
    for attempt in 0..LIST_ATTEMPTS {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let path = dir.join(format!("xfer-drop-{pid}-{nanos}-{attempt}.txt"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(text.as_bytes()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error.into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(E_FAIL.into())
}

fn spawn(exe: &[u16], list: &Path, dest: &str, transfer: Transfer) -> Result<()> {
    let mut command = quote(exe);
    command.extend(" add --list-file ".encode_utf16());
    command.extend(quote(&list.as_os_str().encode_wide().collect::<Vec<_>>()));
    command.extend(" --dest ".encode_utf16());
    command.extend(quote(&dest.encode_utf16().collect::<Vec<_>>()));
    command.push(u16::from(b' '));
    command.extend(transfer.flag().encode_utf16());
    command.push(0);
    let mut application = exe.to_vec();
    application.push(0);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: `application` and `command` are NUL-terminated and writable for the call, `startup` is initialised, and
    // `process` receives the new handles, which are closed below.
    unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut process,
        )?;
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
    }
    Ok(())
}

fn quote(arg: &[u16]) -> Vec<u16> {
    let mut quoted = vec![QUOTE];
    let mut backslashes = 0;
    for &unit in arg {
        match unit {
            BACKSLASH => {
                backslashes += 1;
                quoted.push(unit);
            }
            QUOTE => {
                quoted.extend(repeat_n(BACKSLASH, backslashes + 1));
                quoted.push(QUOTE);
                backslashes = 0;
            }
            _ => {
                backslashes = 0;
                quoted.push(unit);
            }
        }
    }
    quoted.extend(repeat_n(BACKSLASH, backslashes));
    quoted.push(QUOTE);
    quoted
}
