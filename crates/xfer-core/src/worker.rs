use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::copy::{
    Hash, Hooks, LargeArgs, Mode, Placed, SMALL_MAX, copy_large_data, copy_small, hash_file,
    name_problem, place_part, rename_noreplace,
};
use crate::error::{CopyError, ErrorClass, Side, classify, is_already_exists, is_cross_device};
use crate::job::{ActiveEntry, Fault, PassCtx};
use crate::journal::Delta;
use crate::log;
use crate::model::{Decision, Item, ItemEvent, ItemKind, ItemState, JobKind, Verify, WaitReason};
use crate::paths::{lock, part_path};
use crate::protocol::{Event, Existing, ItemView};
use crate::scan::mtime_ns;
use crate::shared::LiveCounters;

const MAX_ATTEMPTS: u32 = 3;
const ACTIVE_MIN_SIZE: u64 = 1024 * 1024;

pub fn source_path(root: &Path, rel: &Path) -> PathBuf {
    let tail: PathBuf = rel.components().skip(1).collect();
    if tail.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(tail)
    }
}

pub fn part_of(dest: &Path, item: &Item) -> PathBuf {
    part_path(&dest.join(&item.rel), item.id.0)
}

pub fn dest_path(dest: &Path, item: &Item) -> PathBuf {
    dest.join(item.dest_rel.as_deref().unwrap_or(&item.rel))
}

pub const ALREADY_THERE: &str = "already at the destination";
const IDENTICAL_MTIME_SLACK_NS: i64 = 2_000_000_000;

/// robocopy's rule for "already copied": a file with the item's size and a modified time within 2 s (FAT and SMB time granularity).
pub fn is_identical(item: &Item, existing: &fs::Metadata) -> bool {
    existing.is_file()
        && existing.len() == item.size
        && (mtime_ns(existing) - item.mtime_ns).abs() <= IDENTICAL_MTIME_SLACK_NS
}

pub enum Planned {
    Skip,
    Copy {
        decision: Decision,
        dest_rel: Option<PathBuf>,
    },
}

fn unused_sibling(dest: &Path, rel: &Path) -> io::Result<PathBuf> {
    let name = rel.file_name().unwrap_or_default();
    let as_path = Path::new(name);
    let stem = as_path.file_stem().unwrap_or(name).to_os_string();
    let ext = as_path.extension().map(std::ffi::OsStr::to_os_string);
    for n in 2u32..100_000 {
        let mut candidate: OsString = stem.clone();
        candidate.push(format!(" ({n})"));
        if let Some(ext) = &ext {
            candidate.push(".");
            candidate.push(ext);
        }
        let rel_candidate = rel.with_file_name(candidate);
        match fs::symlink_metadata(dest.join(&rel_candidate)) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(rel_candidate),
            Err(err) => return Err(err),
            Ok(_) => {}
        }
    }
    Err(io::Error::other("no free name for the second copy"))
}

/// Turns a decision into what the engine does next. Reads the destination for KeepBoth and newer-wins.
pub fn plan_decision(dest: &Path, item: &Item, decision: Decision) -> io::Result<Planned> {
    Ok(match decision {
        Decision::Skip => Planned::Skip,
        Decision::Overwrite => Planned::Copy {
            decision: Decision::Overwrite,
            dest_rel: None,
        },
        Decision::KeepBoth => Planned::Copy {
            decision: Decision::KeepBoth,
            dest_rel: Some(unused_sibling(dest, &item.rel)?),
        },
        Decision::OverwriteIfNewer => {
            let existing = fs::metadata(dest_path(dest, item));
            match existing {
                Ok(meta) if item.mtime_ns > mtime_ns(&meta) => Planned::Copy {
                    decision: Decision::Overwrite,
                    dest_rel: None,
                },
                Ok(_) => Planned::Skip,
                Err(_) => Planned::Copy {
                    decision: Decision::Overwrite,
                    dest_rel: None,
                },
            }
        }
    })
}

pub fn view(dest: &Path, item: &Item) -> ItemView {
    let existing = (item.state == ItemState::Conflict)
        .then(|| fs::metadata(dest_path(dest, item)).ok())
        .flatten()
        .map(|meta| Existing {
            size: meta.len(),
            mtime: mtime_ns(&meta) / 1_000_000,
        });
    ItemView {
        id: item.id,
        rel: item.rel.clone(),
        kind: item.kind,
        size: item.size,
        state: item.state,
        error: item.error.clone(),
        existing,
        src_mtime: item.mtime_ns / 1_000_000,
    }
}

struct ItemHooks<'a> {
    ctx: &'a PassCtx,
    template: Item,
    active: Option<Arc<AtomicU64>>,
}

impl Hooks for ItemHooks<'_> {
    fn should_stop(&self) -> bool {
        self.ctx.should_stop()
    }

    fn progress(&self, bytes: u64) {
        LiveCounters::add(&self.ctx.live.bytes_done, bytes);
        LiveCounters::add(&self.ctx.live.bytes_copied, bytes);
        if let Some(active) = &self.active {
            active.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    fn read_done(&self, bytes: u64, took: Duration) {
        self.ctx.live.io.read.record(bytes, took);
    }

    fn write_done(&self, bytes: u64, took: Duration) {
        self.ctx.live.io.write.record(bytes, took);
    }

    fn throttle(&self, bytes: u64) {
        self.ctx.shared.limiter.acquire(bytes);
    }

    fn resumed(&self, watermark: u64, from: u64) {
        LiveCounters::add(&self.ctx.live.bytes_done, from);
        if let Some(active) = &self.active {
            active.fetch_add(from, Ordering::Relaxed);
        }
        let item = &self.template;
        if from < watermark {
            let mut restarted = item.clone();
            restarted.state = ItemState::Copying;
            restarted.bytes_done = from;
            self.ctx
                .shared
                .journal
                .write_item(&restarted, Delta::default());
        }
        log::line(&format!(
            "job {} item {} {}: watermark {watermark}, continued from byte {from}",
            item.job,
            item.id,
            item.rel.display()
        ));
    }

    fn checkpoint(&self, watermark: u64) {
        crate::check_invariant!(
            watermark <= self.template.size,
            "worker.checkpoint_beyond_size",
            "item {}: watermark {watermark} of {} bytes",
            self.template.id,
            self.template.size
        );
        let mut item = self.template.clone();
        item.state = ItemState::Copying;
        item.bytes_done = watermark;
        self.ctx.shared.journal.write_item(&item, Delta::default());
    }
}

struct ActiveGuard<'a> {
    ctx: &'a PassCtx,
    id: crate::model::ItemId,
    registered: bool,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        if self.registered {
            lock(&self.ctx.run.active).remove(&self.id);
        }
    }
}

enum Step {
    Created,
    Copied { hash: Option<Hash> },
    Renamed,
    Skipped(String),
    Taken,
}

fn fault_error(ctx: &PassCtx, fault: Fault) -> CopyError {
    match fault {
        Fault::Changed => {
            ctx.run
                .request_wait(crate::model::WaitReason::DestinationChanged);
            CopyError::Stopped
        }
        Fault::Io(err) => CopyError::dest(err),
    }
}

fn ensure_parent(ctx: &PassCtx, dst: &Path) -> Result<(), CopyError> {
    match dst.parent() {
        Some(parent) => ctx
            .guard
            .ensure_dir(parent)
            .map_err(|fault| fault_error(ctx, fault)),
        None => Ok(()),
    }
}

fn check_names(ctx: &PassCtx, item: &Item) -> Result<(), CopyError> {
    if !ctx.strict_names {
        return Ok(());
    }
    let rel = item.dest_rel.as_deref().unwrap_or(&item.rel);
    for component in rel.components() {
        if let Some(problem) = name_problem(component.as_os_str()) {
            return Err(CopyError::Rejected(problem));
        }
    }
    Ok(())
}

fn attempt(ctx: &PassCtx, item: &mut Item) -> Result<Step, CopyError> {
    crate::check_invariant!(
        matches!(
            item.state,
            ItemState::Pending | ItemState::Copying | ItemState::Verifying
        ),
        "worker.attempt_on_inactive_item",
        "item {} is {}",
        item.id,
        item.state.as_str()
    );
    check_names(ctx, item)?;
    let src = source_path(&ctx.spec.roots[item.root_idx as usize], &item.rel);
    let dst = dest_path(&ctx.spec.dest, item);
    match item.kind {
        ItemKind::Dir => {
            ctx.guard
                .ensure_dir(&dst)
                .map_err(|fault| fault_error(ctx, fault))?;
            Ok(Step::Created)
        }
        ItemKind::Symlink => symlink(ctx, &src, &dst),
        ItemKind::File => file(ctx, item, &src, &dst),
    }
}

#[cfg(windows)]
fn symlink(_ctx: &PassCtx, _src: &Path, _dst: &Path) -> Result<Step, CopyError> {
    Ok(Step::Skipped(
        "symbolic links, junctions and other reparse points are not copied".to_owned(),
    ))
}

#[cfg(unix)]
fn symlink(ctx: &PassCtx, src: &Path, dst: &Path) -> Result<Step, CopyError> {
    let target = fs::read_link(src).map_err(CopyError::source)?;
    ensure_parent(ctx, dst)?;
    match std::os::unix::fs::symlink(&target, dst) {
        Ok(()) => {
            if ctx.spec.kind == JobKind::Move {
                fs::remove_file(src).map_err(CopyError::source)?;
            }
            Ok(Step::Copied { hash: None })
        }
        Err(err) if is_already_exists(&err) => {
            if fs::read_link(dst).is_ok_and(|existing| existing == target) {
                Ok(Step::Copied { hash: None })
            } else {
                Ok(Step::Taken)
            }
        }
        Err(err)
            if err.kind() == io::ErrorKind::PermissionDenied
                || err.kind() == io::ErrorKind::Unsupported =>
        {
            Ok(Step::Skipped(
                "the destination does not support symbolic links".to_owned(),
            ))
        }
        Err(err) => Err(CopyError::dest(err)),
    }
}

fn file(ctx: &PassCtx, item: &mut Item, src: &Path, dst: &Path) -> Result<Step, CopyError> {
    let mode = if item.decision == Some(Decision::Overwrite) {
        Mode::Replace
    } else {
        Mode::CreateNew
    };
    ensure_parent(ctx, dst)?;
    if mode == Mode::CreateNew
        && item.state == ItemState::Pending
        && ctx.spec.options.skip_identical
        && fs::metadata(dst).is_ok_and(|meta| is_identical(item, &meta))
    {
        return Ok(Step::Skipped(ALREADY_THERE.to_owned()));
    }
    if ctx.same_volume_move(item.root_idx) {
        match move_by_rename(src, dst, mode) {
            Ok(Some(step)) => return Ok(step),
            Ok(None) => {}
            Err(err) => return Err(err),
        }
    }
    let want_hash = ctx.spec.options.verify == Verify::Hash;
    let part = part_of(&ctx.spec.dest, item);
    let durable = ctx.spec.kind == JobKind::Move;
    let hooks = ItemHooks {
        ctx,
        template: item.clone(),
        active: None,
    };
    if item.size <= SMALL_MAX {
        let placed = copy_small(src, dst, &part, mode, want_hash, durable, &hooks)?;
        return match placed {
            Placed::Taken => Ok(Step::Taken),
            Placed::Done { hash } => {
                if let Some(expected) = hash {
                    verify_destination(dst, expected, &hooks)?;
                }
                Ok(Step::Copied { hash })
            }
        };
    }
    large(ctx, item, src, dst, &part, mode, want_hash)
}

fn move_by_rename(src: &Path, dst: &Path, mode: Mode) -> Result<Option<Step>, CopyError> {
    let renamed = match mode {
        Mode::CreateNew => rename_noreplace(src, dst),
        Mode::Replace => fs::rename(src, dst),
    };
    match renamed {
        Ok(()) => Ok(Some(Step::Renamed)),
        Err(err) if is_already_exists(&err) && mode == Mode::CreateNew => Ok(Some(Step::Taken)),
        Err(err) if is_cross_device(&err) => Ok(None),
        Err(err) => Err(CopyError::Io {
            err,
            side: Side::Destination,
        }),
    }
}

fn verify_destination(dst: &Path, expected: Hash, hooks: &dyn Hooks) -> Result<(), CopyError> {
    let actual = hash_file(dst, Side::Destination, hooks)?;
    if actual == expected {
        return Ok(());
    }
    let _ = fs::remove_file(dst);
    Err(CopyError::Mismatch)
}

fn large(
    ctx: &PassCtx,
    item: &mut Item,
    src: &Path,
    dst: &Path,
    part: &Path,
    mode: Mode,
    want_hash: bool,
) -> Result<Step, CopyError> {
    if mode == Mode::CreateNew && fs::symlink_metadata(dst).is_ok() {
        return if placed_by_us(ctx, item, src, dst, part, want_hash)? {
            Ok(Step::Copied { hash: item.hash })
        } else {
            Ok(Step::Taken)
        };
    }
    let resume = if matches!(item.state, ItemState::Copying | ItemState::Verifying) {
        item.bytes_done
    } else {
        0
    };
    if item.state == ItemState::Pending {
        item.state = item.state.on(ItemEvent::Start).map_err(bad_state)?;
        ctx.shared.journal.write_item(item, Delta::default());
    }
    let done = Arc::new(AtomicU64::new(0));
    let registered = item.size >= ACTIVE_MIN_SIZE;
    if registered {
        let name = dst
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        lock(&ctx.run.active).insert(
            item.id,
            ActiveEntry {
                name,
                size: item.size,
                done: Arc::clone(&done),
            },
        );
    }
    let _guard = ActiveGuard {
        ctx,
        id: item.id,
        registered,
    };
    let hooks = ItemHooks {
        ctx,
        template: item.clone(),
        active: Some(done),
    };
    let data = copy_large_data(&LargeArgs {
        src,
        part,
        size: item.size,
        mtime_ns: item.mtime_ns,
        resume,
        want_hash,
        hooks: &hooks,
    })?;
    if let Some(expected) = data.hash {
        item.state = ItemState::Verifying;
        item.bytes_done = item.size;
        item.hash = Some(expected);
        ctx.shared.journal.write_item(item, Delta::default());
        let actual = hash_file(part, Side::Destination, &hooks)?;
        if actual != expected {
            let _ = fs::remove_file(part);
            return Err(CopyError::Mismatch);
        }
    }
    if place_part(part, dst, mode)? {
        Ok(Step::Copied { hash: data.hash })
    } else {
        item.bytes_done = item.size;
        Ok(Step::Taken)
    }
}

fn placed_by_us(
    ctx: &PassCtx,
    item: &Item,
    src: &Path,
    dst: &Path,
    part: &Path,
    want_hash: bool,
) -> Result<bool, CopyError> {
    if !matches!(item.state, ItemState::Copying | ItemState::Verifying) || part.exists() {
        return Ok(false);
    }
    let Ok(meta) = fs::metadata(dst) else {
        return Ok(false);
    };
    if meta.len() != item.size || mtime_ns(&meta) != item.mtime_ns {
        return Ok(false);
    }
    if want_hash {
        let hooks = ItemHooks {
            ctx,
            template: item.clone(),
            active: None,
        };
        let from_source = hash_file(src, Side::Source, &hooks)?;
        let on_disk = hash_file(dst, Side::Destination, &hooks)?;
        return Ok(from_source == on_disk);
    }
    Ok(true)
}

fn bad_state(err: crate::model::BadTransition) -> CopyError {
    CopyError::dest(io::Error::other(err.to_string()))
}

/// Runs one item to a state the journal can keep: done, skipped, in conflict, failed, or untouched when stopped.
pub fn process(ctx: &PassCtx, mut item: Item) {
    if ctx.should_stop() {
        return;
    }
    let mut decisions_applied = 0;
    loop {
        match attempt(ctx, &mut item) {
            Ok(Step::Taken) => {
                if !resolve_taken(ctx, &mut item, &mut decisions_applied) {
                    return;
                }
            }
            Ok(step) => {
                complete(ctx, &mut item, step);
                return;
            }
            Err(CopyError::Stopped) => return,
            Err(CopyError::Rejected(reason)) => {
                fail(ctx, &mut item, &reason);
                return;
            }
            Err(CopyError::SourceChanged) => {
                if !refresh_source(ctx, &mut item) {
                    return;
                }
            }
            Err(CopyError::Mismatch) => {
                item.bytes_done = 0;
                item.hash = None;
                item.state = ItemState::Copying;
                if !count_attempt(ctx, &mut item, &CopyError::Mismatch.to_string()) {
                    return;
                }
            }
            Err(CopyError::Io { err, side })
                if side == Side::Source
                    && crate::error::is_not_found(&err)
                    && moved_already(ctx, &mut item) =>
            {
                return;
            }
            Err(CopyError::Io { err, side }) => {
                let parent_ours =
                    item_dest_parent(ctx, &item).is_some_and(|p| ctx.guard.created_by_us(&p));
                match classify(&err, side, parent_ours) {
                    ErrorClass::Wait(reason) => {
                        ctx.run.request_wait(refine_reason(ctx, side, reason));
                        return;
                    }
                    ErrorClass::RetryInPlace => {
                        std::thread::sleep(Duration::from_secs(1));
                        if ctx.should_stop() || !count_attempt(ctx, &mut item, &err.to_string()) {
                            return;
                        }
                    }
                    ErrorClass::Permanent => {
                        let text = CopyError::Io { err, side }.to_string();
                        std::thread::sleep(Duration::from_millis(250));
                        if ctx.should_stop() || !count_attempt(ctx, &mut item, &text) {
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn refine_reason(ctx: &PassCtx, side: Side, reason: WaitReason) -> WaitReason {
    if side == Side::Destination
        && reason == WaitReason::DestinationUnreachable
        && matches!(ctx.guard.check_identity(), Err(Fault::Changed))
    {
        return WaitReason::DestinationChanged;
    }
    reason
}

fn moved_already(ctx: &PassCtx, item: &mut Item) -> bool {
    if ctx.spec.kind != JobKind::Move || item.kind != ItemKind::File {
        return false;
    }
    let dst = dest_path(&ctx.spec.dest, item);
    let matches =
        fs::metadata(&dst).is_ok_and(|m| m.len() == item.size && mtime_ns(&m) == item.mtime_ns);
    if !matches {
        return false;
    }
    item.state = ItemState::SourceDeleted;
    item.bytes_done = item.size;
    ctx.shared.journal.write_item(
        item,
        Delta {
            files_done: 1,
            bytes_done: i64::try_from(item.size).unwrap_or(i64::MAX),
            ..Delta::default()
        },
    );
    LiveCounters::add(&ctx.live.files_done, 1);
    LiveCounters::add(&ctx.live.bytes_done, item.size);
    log::line(&format!(
        "job {} item {}: source already deleted after a verified copy, finished",
        item.job, item.id
    ));
    true
}

fn item_dest_parent(ctx: &PassCtx, item: &Item) -> Option<PathBuf> {
    dest_path(&ctx.spec.dest, item)
        .parent()
        .map(Path::to_path_buf)
}

fn count_attempt(ctx: &PassCtx, item: &mut Item, reason: &str) -> bool {
    item.attempts += 1;
    if item.attempts >= MAX_ATTEMPTS {
        fail(ctx, item, reason);
        return false;
    }
    true
}

fn refresh_source(ctx: &PassCtx, item: &mut Item) -> bool {
    let src = source_path(&ctx.spec.roots[item.root_idx as usize], &item.rel);
    match fs::metadata(&src) {
        Ok(meta) => {
            item.size = meta.len();
            item.mtime_ns = mtime_ns(&meta);
            item.bytes_done = 0;
            item.hash = None;
            item.state = if item.state == ItemState::Pending {
                ItemState::Pending
            } else {
                ItemState::Copying
            };
            count_attempt(ctx, item, "the source kept changing while it was copied")
        }
        Err(err) => {
            fail(ctx, item, &format!("source: {err}"));
            false
        }
    }
}

fn fail(ctx: &PassCtx, item: &mut Item, reason: &str) {
    if let Ok(next) = item.state.on(ItemEvent::GiveUp) {
        item.state = next;
    } else {
        item.state = ItemState::Failed;
    }
    item.error = Some(reason.to_owned());
    let counted = item.kind != ItemKind::Dir;
    ctx.shared.journal.write_item(
        item,
        Delta {
            files_failed: i64::from(counted),
            ..Delta::default()
        },
    );
    if counted {
        LiveCounters::add(&ctx.live.files_failed, 1);
    }
    let _ = fs::remove_file(part_of(&ctx.spec.dest, item));
    log::line(&format!(
        "job {} item {} failed: {reason}",
        item.job, item.id
    ));
}

fn complete(ctx: &PassCtx, item: &mut Item, step: Step) {
    let counted = item.kind != ItemKind::Dir;
    let size = if counted { item.size } else { 0 };
    let mut live_bytes = 0;
    let mut note = None;
    match step {
        Step::Skipped(reason) => {
            item.state = ItemState::Skipped;
            item.error = Some(reason);
            live_bytes = size;
        }
        Step::Renamed => {
            item.state = ItemState::SourceDeleted;
            live_bytes = size;
        }
        Step::Created | Step::Copied { .. } => {
            if let Step::Copied { hash } = step {
                item.hash = hash;
                item.bytes_done = item.size;
            }
            let was_pending = item.state == ItemState::Pending;
            let started = if was_pending {
                item.state.on(ItemEvent::Start)
            } else {
                Ok(item.state)
            };
            item.state = started
                .and_then(|s| s.on(ItemEvent::Complete))
                .unwrap_or(ItemState::Done);
            crate::check_invariant!(
                item.kind != ItemKind::File || item.bytes_done == item.size,
                "worker.done_without_all_bytes",
                "item {}: {} of {} bytes",
                item.id,
                item.bytes_done,
                item.size
            );
            if ctx.spec.kind == JobKind::Move && item.kind != ItemKind::Dir {
                let src = source_path(&ctx.spec.roots[item.root_idx as usize], &item.rel);
                match fs::remove_file(&src) {
                    Ok(()) => item.state = ItemState::SourceDeleted,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        item.state = ItemState::SourceDeleted;
                    }
                    Err(err) => {
                        note = Some(format!("copied, but the source was not deleted: {err}"))
                    }
                }
            }
        }
        Step::Taken => return,
    }
    if note.is_some() {
        item.error = note;
    }
    ctx.shared.journal.write_item(
        item,
        Delta {
            files_done: i64::from(counted),
            bytes_done: i64::try_from(size).unwrap_or(i64::MAX),
            ..Delta::default()
        },
    );
    if counted {
        LiveCounters::add(&ctx.live.files_done, 1);
        LiveCounters::add(&ctx.live.bytes_done, live_bytes);
    }
}

fn resolve_taken(ctx: &PassCtx, item: &mut Item, applied: &mut u32) -> bool {
    let Some(policy) = ctx.spec.options.on_conflict else {
        mark_conflict(ctx, item);
        return false;
    };
    *applied += 1;
    if *applied > 100 {
        fail(ctx, item, "no free name for the second copy");
        return false;
    }
    match plan_decision(&ctx.spec.dest, item, policy) {
        Ok(Planned::Skip) => {
            remove_part(&ctx.spec.dest, item);
            item.state = item.state.on(ItemEvent::Skip).unwrap_or(ItemState::Skipped);
            complete_skipped(ctx, item);
            false
        }
        Ok(Planned::Copy { decision, dest_rel }) => {
            item.decision = Some(decision);
            if dest_rel.is_some() {
                item.dest_rel = dest_rel;
            }
            true
        }
        Err(err) => {
            fail(ctx, item, &format!("destination: {err}"));
            false
        }
    }
}

fn complete_skipped(ctx: &PassCtx, item: &mut Item) {
    let size = item.size;
    ctx.shared.journal.write_item(
        item,
        Delta {
            files_done: 1,
            bytes_done: i64::try_from(size).unwrap_or(i64::MAX),
            ..Delta::default()
        },
    );
    LiveCounters::add(&ctx.live.files_done, 1);
    LiveCounters::add(&ctx.live.bytes_done, size);
}

fn mark_conflict(ctx: &PassCtx, item: &mut Item) {
    item.state = item
        .state
        .on(ItemEvent::FoundConflict)
        .unwrap_or(ItemState::Conflict);
    ctx.shared.journal.write_item(
        item,
        Delta {
            conflicts: 1,
            ..Delta::default()
        },
    );
    LiveCounters::add(&ctx.live.conflicts, 1);
    ctx.shared.bus.send(&Event::Conflict {
        job: item.job,
        item: view(&ctx.spec.dest, item),
    });
}

/// Moves Conflict items whose destination file is identical to the source to Skipped, for conflicts recorded before the rule applied.
pub fn clear_identical_conflicts(ctx: &PassCtx) {
    let job = ctx.spec.id;
    let Ok(conflicts) = ctx.shared.journal.conflict_items(job) else {
        return;
    };
    let mut cleared = 0u64;
    for listed in conflicts {
        if ctx.should_stop() {
            break;
        }
        let existing = match fs::metadata(dest_path(&ctx.spec.dest, &listed)) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => break,
        };
        if !is_identical(&listed, &existing) {
            continue;
        }
        let Ok(Some(mut item)) = ctx.shared.journal.item(listed.id) else {
            continue;
        };
        let Ok(next) = item.state.on(ItemEvent::Skip) else {
            continue;
        };
        if item.state != ItemState::Conflict {
            continue;
        }
        item.state = next;
        item.error = Some(ALREADY_THERE.to_owned());
        remove_part(&ctx.spec.dest, &item);
        ctx.shared.journal.write_item(
            &item,
            Delta {
                files_done: 1,
                bytes_done: i64::try_from(item.size).unwrap_or(i64::MAX),
                conflicts: -1,
                ..Delta::default()
            },
        );
        LiveCounters::subtract(&ctx.live.conflicts, 1);
        LiveCounters::add(&ctx.live.files_done, 1);
        LiveCounters::add(&ctx.live.bytes_done, item.size);
        cleared += 1;
    }
    if cleared > 0 {
        log::line(&format!(
            "job {job}: {cleared} conflicts were files already at the destination, now skipped"
        ));
    }
}

pub fn remove_part(dest: &Path, item: &Item) {
    let _ = fs::remove_file(part_of(dest, item));
}
