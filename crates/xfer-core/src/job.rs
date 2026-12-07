use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::copy::SMALL_MAX;
use crate::error::{ErrorClass, Side, classify};
use crate::identity::{self, Identity};
use crate::journal::Counters;
use crate::log;
use crate::model::{
    Item, ItemId, ItemKind, ItemState, JobId, JobKind, JobOptions, ScannedItem, WaitReason,
};
use crate::paths::{lock, root_name};
use crate::protocol::ActiveFile;
use crate::queue::WorkQueue;
use crate::scan::{ns_to_system_time, scan_root};
use crate::shared::{LiveCounters, Shared};
use crate::worker;

pub const RUN: u8 = 0;
pub const PAUSE: u8 = 1;
pub const WAIT: u8 = 2;
pub const CANCEL: u8 = 3;
pub const SHUTDOWN: u8 = 4;

const PAGE: u32 = 1000;
const IDENTITY_RECHECK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOutcome {
    Finished { any_failed: bool },
    Paused,
    Waiting(WaitReason),
    Cancelled,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct JobSpec {
    pub id: JobId,
    pub kind: JobKind,
    pub dest: PathBuf,
    pub roots: Vec<PathBuf>,
    pub options: JobOptions,
    pub identity: Identity,
    pub scan_done: bool,
    pub small_workers: usize,
    pub large_workers: usize,
}

pub struct ActiveEntry {
    pub name: String,
    pub size: u64,
    pub done: Arc<AtomicU64>,
}

/// The live side of one pass over a job: stop requests, in-flight files, and the result.
pub struct JobRun {
    stop: AtomicU8,
    wait: Mutex<Option<WaitReason>>,
    pub finished: AtomicBool,
    pub outcome: Mutex<Option<PassOutcome>>,
    pub active: Mutex<HashMap<ItemId, ActiveEntry>>,
    requeue: Mutex<VecDeque<ItemId>>,
    wake: Condvar,
    wake_lock: Mutex<()>,
}

impl JobRun {
    pub fn new() -> JobRun {
        JobRun {
            stop: AtomicU8::new(RUN),
            wait: Mutex::new(None),
            finished: AtomicBool::new(false),
            outcome: Mutex::new(None),
            active: Mutex::new(HashMap::new()),
            requeue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
        }
    }

    pub fn stop_code(&self) -> u8 {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn request_stop(&self, code: u8) {
        self.stop.fetch_max(code, Ordering::Relaxed);
        self.wake.notify_all();
    }

    pub fn request_wait(&self, reason: WaitReason) {
        lock(&self.wait).get_or_insert(reason);
        self.request_stop(WAIT);
    }

    pub fn wait_reason(&self) -> Option<WaitReason> {
        *lock(&self.wait)
    }

    pub fn push_requeue(&self, item: ItemId) {
        lock(&self.requeue).push_back(item);
        self.wake.notify_all();
    }

    fn pop_requeue(&self) -> Option<ItemId> {
        lock(&self.requeue).pop_front()
    }

    fn nap(&self, how_long: Duration) {
        let guard = lock(&self.wake_lock);
        let _ = self.wake.wait_timeout(guard, how_long);
    }

    pub fn active_files(&self) -> Vec<ActiveFile> {
        let mut files: Vec<(ItemId, ActiveFile)> = lock(&self.active)
            .iter()
            .map(|(id, entry)| {
                (
                    *id,
                    ActiveFile {
                        item: *id,
                        name: entry.name.clone(),
                        size: entry.size,
                        done: entry.done.load(Ordering::Relaxed),
                    },
                )
            })
            .collect();
        files.sort_by_key(|(id, _)| *id);
        files.into_iter().take(8).map(|(_, f)| f).collect()
    }
}

impl Default for JobRun {
    fn default() -> JobRun {
        JobRun::new()
    }
}

#[derive(Debug)]
pub enum Fault {
    Changed,
    Io(io::Error),
}

/// Guards every write under the destination root: the root must still be the volume the job started on.
pub struct DestGuard {
    root: PathBuf,
    identity: Identity,
    ensured: Mutex<HashSet<PathBuf>>,
    checked: Mutex<Option<Instant>>,
}

impl DestGuard {
    pub fn new(root: PathBuf, identity: Identity) -> DestGuard {
        DestGuard {
            root,
            identity,
            ensured: Mutex::new(HashSet::new()),
            checked: Mutex::new(None),
        }
    }

    pub fn check_identity(&self) -> Result<(), Fault> {
        let now = identity::of(&self.root).map_err(Fault::Io)?;
        if now == self.identity {
            lock(&self.ensured).insert(self.root.clone());
            Ok(())
        } else {
            Err(Fault::Changed)
        }
    }

    pub fn ensure_dir(&self, dir: &Path) -> Result<(), Fault> {
        if lock(&self.ensured).contains(dir) {
            return Ok(());
        }
        let recent = lock(&self.checked).is_some_and(|at| at.elapsed() < IDENTITY_RECHECK);
        if !recent {
            self.check_identity()?;
            *lock(&self.checked) = Some(Instant::now());
        }
        let mut missing = Vec::new();
        {
            let ensured = lock(&self.ensured);
            for ancestor in dir.ancestors() {
                if ensured.contains(ancestor) {
                    break;
                }
                missing.push(ancestor.to_path_buf());
            }
            if missing.len() == dir.ancestors().count() {
                return Err(Fault::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the folder is not under the destination root",
                )));
            }
        }
        for level in missing.iter().rev() {
            match fs::DirBuilder::new().create(level) {
                Ok(()) => {}
                Err(err) if fs::metadata(level).is_ok_and(|m| m.is_dir()) => {
                    let _ = err;
                }
                Err(err) => return Err(Fault::Io(err)),
            }
            lock(&self.ensured).insert(level.clone());
        }
        Ok(())
    }

    pub fn created_by_us(&self, dir: &Path) -> bool {
        lock(&self.ensured).contains(dir)
    }
}

pub struct PassCtx {
    pub shared: Arc<Shared>,
    pub spec: Arc<JobSpec>,
    pub run: Arc<JobRun>,
    pub live: Arc<LiveCounters>,
    pub guard: DestGuard,
    pub strict_names: bool,
    small_queue: WorkQueue<Item>,
    large_queue: WorkQueue<Item>,
    inflight: AtomicUsize,
    scanning: AtomicBool,
    same_volume: Vec<OnceLock<bool>>,
}

impl PassCtx {
    pub fn should_stop(&self) -> bool {
        self.run.stop_code() != RUN
    }

    pub fn same_volume_move(&self, root_idx: u32) -> bool {
        if self.spec.kind != JobKind::Move {
            return false;
        }
        let Some(slot) = self.same_volume.get(root_idx as usize) else {
            return false;
        };
        *slot.get_or_init(|| {
            let root = &self.spec.roots[root_idx as usize];
            let holder = root
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(root);
            identity::of(holder).is_ok_and(|id| id == self.spec.identity)
        })
    }

    fn submit(&self, item: Item) -> bool {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        let queue = if item.kind == ItemKind::File && item.size > SMALL_MAX {
            &self.large_queue
        } else {
            &self.small_queue
        };
        let accepted = queue.push(item, || self.should_stop());
        if !accepted {
            self.inflight.fetch_sub(1, Ordering::SeqCst);
        }
        accepted
    }

    pub fn finish_item(&self) {
        self.inflight.fetch_sub(1, Ordering::SeqCst);
        self.run.wake.notify_all();
    }
}

fn preflight(ctx: &PassCtx) -> Result<(), WaitReason> {
    match ctx.guard.check_identity() {
        Ok(()) => {}
        Err(Fault::Changed) => return Err(WaitReason::DestinationChanged),
        Err(Fault::Io(err)) => {
            return Err(match classify(&err, Side::Destination, true) {
                ErrorClass::Wait(reason) => reason,
                _ => WaitReason::DestinationUnreachable,
            });
        }
    }
    if !ctx.spec.scan_done {
        for root in &ctx.spec.roots {
            if fs::symlink_metadata(root).is_err() {
                return Err(WaitReason::SourceUnreachable);
            }
        }
    }
    Ok(())
}

fn scan_thread(ctx: &PassCtx) {
    for (idx, root) in ctx.spec.roots.iter().enumerate() {
        let name = root_name(root);
        let mut sink = |batch: Vec<ScannedItem>| -> bool {
            if ctx.should_stop() {
                return false;
            }
            match ctx.shared.journal.insert_items(ctx.spec.id, batch) {
                Ok(inserted) => {
                    for (_, item) in &inserted {
                        if item.kind != ItemKind::Dir {
                            LiveCounters::add(&ctx.live.files_total, 1);
                            LiveCounters::add(&ctx.live.bytes_total, item.size);
                        }
                    }
                    true
                }
                Err(err) => {
                    log::line(&format!("job {}: {err}", ctx.spec.id));
                    false
                }
            }
        };
        match scan_root(
            u32::try_from(idx).unwrap_or(u32::MAX),
            root,
            &name,
            &mut sink,
        ) {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => match classify(&err, Side::Source, false) {
                ErrorClass::Wait(reason) => {
                    ctx.run.request_wait(reason);
                    return;
                }
                _ => {
                    let failed = ScannedItem {
                        root_idx: u32::try_from(idx).unwrap_or(u32::MAX),
                        rel: PathBuf::from(&name),
                        kind: ItemKind::File,
                        size: 0,
                        mtime_ns: 0,
                        failure: Some(format!("cannot read source: {err}")),
                    };
                    let _ = ctx.shared.journal.insert_items(ctx.spec.id, vec![failed]);
                }
            },
        }
    }
    ctx.shared.journal.set_scan_done(ctx.spec.id);
    ctx.live.scan_done.store(true, Ordering::Relaxed);
}

fn dispatch(ctx: &PassCtx) -> Option<PassOutcome> {
    let job = ctx.spec.id;
    let mut cursor = ItemId(0);
    loop {
        if ctx.should_stop() {
            return None;
        }
        while let Some(id) = ctx.run.pop_requeue() {
            if let Ok(Some(item)) = ctx.shared.journal.item(id)
                && matches!(item.state, ItemState::Pending | ItemState::Copying)
                && !ctx.submit(item)
            {
                return None;
            }
        }
        let was_scanning = ctx.scanning.load(Ordering::SeqCst);
        let page = match ctx.shared.journal.next_items(job, cursor, PAGE) {
            Ok(page) => page,
            Err(err) => {
                log::line(&format!("job {job}: {err}"));
                ctx.run.nap(Duration::from_secs(1));
                continue;
            }
        };
        if let Some(last) = page.last() {
            cursor = last.id;
            for item in page {
                if !ctx.submit(item) {
                    return None;
                }
            }
            continue;
        }
        if was_scanning {
            ctx.run.nap(Duration::from_millis(50));
            continue;
        }
        if ctx.inflight.load(Ordering::SeqCst) > 0 {
            ctx.run.nap(Duration::from_millis(20));
            continue;
        }
        match ctx.shared.journal.unfinished_items(job) {
            Ok(0) => {
                let any_failed = ctx.shared.journal.failed_items(job).unwrap_or(0) > 0;
                return Some(PassOutcome::Finished { any_failed });
            }
            _ => ctx.run.nap(Duration::from_millis(200)),
        }
    }
}

fn set_dir_mtime(path: &Path, mtime_ns: i64) {
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    options.read(true);
    if let Ok(dir) = options.open(path) {
        let _ = dir.set_modified(ns_to_system_time(mtime_ns));
    }
}

fn finalize(ctx: &PassCtx) {
    let Ok(dirs) = ctx.shared.journal.dirs_descending(ctx.spec.id) else {
        return;
    };
    for mut dir in dirs {
        let dest = worker::dest_path(&ctx.spec.dest, &dir);
        set_dir_mtime(&dest, dir.mtime_ns);
        if ctx.spec.kind == JobKind::Move {
            let src = worker::source_path(&ctx.spec.roots[dir.root_idx as usize], &dir.rel);
            if fs::remove_dir(&src).is_ok()
                && let Ok(next) = dir.state.on(crate::model::ItemEvent::DeleteSource)
            {
                dir.state = next;
                ctx.shared
                    .journal
                    .write_item(&dir, crate::journal::Delta::default());
            }
        }
    }
}

/// Runs one pass over a job on the calling thread and records the result in `run`.
pub fn run_pass(
    shared: Arc<Shared>,
    spec: Arc<JobSpec>,
    run: Arc<JobRun>,
    live: Arc<LiveCounters>,
) {
    let outcome = pass(&shared, &spec, &run, &live);
    *lock(&run.outcome) = Some(outcome);
    run.finished.store(true, Ordering::SeqCst);
}

fn pass(
    shared: &Arc<Shared>,
    spec: &Arc<JobSpec>,
    run: &Arc<JobRun>,
    live: &Arc<LiveCounters>,
) -> PassOutcome {
    let counters = shared.journal.recount(spec.id).unwrap_or_default();
    live.reset(&counters, spec.scan_done);
    let ctx = Arc::new(PassCtx {
        shared: Arc::clone(shared),
        spec: Arc::clone(spec),
        run: Arc::clone(run),
        live: Arc::clone(live),
        guard: DestGuard::new(spec.dest.clone(), spec.identity.clone()),
        strict_names: cfg!(windows) || spec.identity.is_network_root(),
        small_queue: WorkQueue::new(256),
        large_queue: WorkQueue::new(usize::MAX),
        inflight: AtomicUsize::new(0),
        scanning: AtomicBool::new(!spec.scan_done),
        same_volume: spec.roots.iter().map(|_| OnceLock::new()).collect(),
    });
    if let Err(reason) = preflight(&ctx) {
        return PassOutcome::Waiting(reason);
    }
    let mut handles = Vec::new();
    if !spec.scan_done {
        let scan_ctx = Arc::clone(&ctx);
        handles.push(std::thread::spawn(move || {
            scan_thread(&scan_ctx);
            scan_ctx.scanning.store(false, Ordering::SeqCst);
            scan_ctx.run.wake.notify_all();
        }));
    }
    if spec.options.skip_identical {
        let sweep_ctx = Arc::clone(&ctx);
        handles.push(std::thread::spawn(move || {
            worker::clear_identical_conflicts(&sweep_ctx);
        }));
    }
    for _ in 0..spec.small_workers.max(1) {
        let worker_ctx = Arc::clone(&ctx);
        handles.push(std::thread::spawn(move || {
            while let Some(item) = worker_ctx.small_queue.pop() {
                worker::process(&worker_ctx, item);
                worker_ctx.finish_item();
            }
        }));
    }
    for _ in 0..spec.large_workers.max(1) {
        let worker_ctx = Arc::clone(&ctx);
        handles.push(std::thread::spawn(move || {
            while let Some(item) = worker_ctx.large_queue.pop() {
                worker::process(&worker_ctx, item);
                worker_ctx.finish_item();
            }
        }));
    }
    let finished = dispatch(&ctx);
    ctx.small_queue.close();
    ctx.large_queue.close();
    for handle in handles {
        let _ = handle.join();
    }
    if let Some(outcome) = finished {
        finalize(&ctx);
        if let Ok(counters) = shared.journal.recount(spec.id) {
            crate::check_invariant!(
                counters.files_done + counters.files_failed == counters.files_total
                    && counters.bytes_done <= counters.bytes_total,
                "job.finished_counters_unbalanced",
                "job {}: {counters:?}",
                spec.id
            );
            shared.journal.set_counters(spec.id, counters);
        }
        return outcome;
    }
    match ctx.run.stop_code() {
        PAUSE => PassOutcome::Paused,
        WAIT => PassOutcome::Waiting(
            ctx.run
                .wait_reason()
                .unwrap_or(WaitReason::DestinationUnreachable),
        ),
        CANCEL => PassOutcome::Cancelled,
        _ => PassOutcome::Shutdown,
    }
}

pub fn snapshot_counters(live: &LiveCounters) -> Counters {
    live.snapshot()
}
