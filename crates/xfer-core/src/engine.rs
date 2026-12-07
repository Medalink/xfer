use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::{ErrorClass, Side, classify};
use crate::identity::{self, Identity};
use crate::inhibit::Inhibitor;
use crate::job::{CANCEL, JobRun, JobSpec, PAUSE, PassOutcome, SHUTDOWN, run_pass};
use crate::journal::{Delta, JobRow, Journal, NewJob};
use crate::limit::Limiter;
use crate::log;
use crate::model::{
    Decision, ItemEvent, ItemFilter, ItemId, ItemState, JobEvent, JobId, JobKind, JobOptions,
    JobState, Settings, WaitReason,
};
use crate::paths::{lock, now_ms};
use crate::protocol::{Event, IoSample, ItemView, JobSummary, ResolveTarget};
use crate::shared::{Bus, LiveCounters, Shared};
use crate::worker::{self, Planned};

const TICK: Duration = Duration::from_millis(100);
const IDENTITY_EVERY: Duration = Duration::from_secs(2);
const BACKOFF_SECS: [i64; 6] = [1, 2, 4, 8, 15, 30];
const RATE_WINDOW: Duration = Duration::from_millis(250);
const RATE_TIME_CONSTANT: f64 = 5.0;
const IO_WINDOW: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
enum Probe {
    Passed,
    Failed(WaitReason),
}

struct ProbeSlot {
    result: Mutex<Option<Probe>>,
}

struct Entry {
    id: JobId,
    kind: JobKind,
    dest: PathBuf,
    roots: Vec<PathBuf>,
    options: JobOptions,
    identity: Identity,
    state: JobState,
    created_at: i64,
    finished_at: Option<i64>,
    live: Arc<LiveCounters>,
    run: Option<Arc<JobRun>>,
    pass_started: Instant,
    probe: Option<Arc<ProbeSlot>>,
    attempts: usize,
    force_start: bool,
    cleanup: bool,
    last_identity_check: Instant,
    rate: f64,
    meter_bytes: u64,
    meter_at: Instant,
    io: Option<IoSample>,
    io_at: Instant,
    last_emit: Instant,
    last_signature: u64,
}

impl Entry {
    fn from_row(row: JobRow) -> Entry {
        let live = Arc::new(LiveCounters::from_journal(&row.counters, row.scan_done));
        let now = Instant::now();
        Entry {
            id: row.id,
            kind: row.kind,
            dest: row.dest,
            roots: row.roots,
            options: row.options,
            identity: row.identity,
            state: row.state,
            created_at: row.created_at,
            finished_at: row.finished_at,
            meter_bytes: 0,
            live,
            run: None,
            pass_started: now,
            probe: None,
            attempts: 0,
            force_start: false,
            cleanup: false,
            last_identity_check: now,
            rate: 0.0,
            meter_at: now,
            io: None,
            io_at: now,
            last_emit: now,
            last_signature: 0,
        }
    }

    fn summary(&self) -> JobSummary {
        let counters = self.live.snapshot();
        let scan_done = self.live.scan_done.load(Ordering::Relaxed);
        let rate = self.rate as u64;
        let eta_secs = (scan_done && rate > 0)
            .then(|| counters.bytes_total.saturating_sub(counters.bytes_done) / rate);
        JobSummary {
            id: self.id,
            kind: self.kind,
            sources: self.roots.clone(),
            dest: self.dest.clone(),
            state: self.state,
            scan_done,
            files_total: counters.files_total,
            bytes_total: counters.bytes_total,
            files_done: counters.files_done,
            bytes_done: counters.bytes_done,
            files_failed: counters.files_failed,
            conflicts: counters.conflicts,
            rate,
            eta_secs,
            io: self.io,
            active: self
                .run
                .as_ref()
                .map(|r| r.active_files())
                .unwrap_or_default(),
            created_at: self.created_at,
            finished_at: self.finished_at,
        }
    }

    fn signature(&self) -> u64 {
        let c = self.live.snapshot();
        let state = match self.state {
            JobState::Queued => 1,
            JobState::Running => 2,
            JobState::Paused => 3,
            JobState::Waiting {
                reason, retry_at, ..
            } => 4 + reason as u64 * 7 + retry_at as u64,
            JobState::Done => 5,
            JobState::DoneWithErrors => 6,
            JobState::Cancelled => 7,
        };
        let mut h = state;
        for v in [
            c.files_total,
            c.bytes_total,
            c.files_done,
            c.bytes_done,
            c.files_failed,
            c.conflicts,
            u64::from(self.live.scan_done.load(Ordering::Relaxed)),
            self.io.map_or(0, |io| io.at.unsigned_abs()),
        ] {
            h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(v);
        }
        h
    }

    fn apply(&mut self, shared: &Shared, event: JobEvent) -> Result<(), String> {
        self.state = self.state.on(event).map_err(|e| e.to_string())?;
        if self.state != JobState::Running {
            self.io = None;
        }
        let finished_at = self.state.is_finished().then(now_ms);
        if finished_at.is_some() {
            self.finished_at = finished_at;
        }
        crate::check_invariant!(
            !self.state.is_finished() || self.finished_at.is_some(),
            "engine.finished_job_without_timestamp",
            "job {} is {}",
            self.id,
            self.state.name()
        );
        shared
            .journal
            .set_job_state(self.id, self.state, finished_at);
        self.emit(shared);
        Ok(())
    }

    fn emit(&mut self, shared: &Shared) {
        self.last_emit = Instant::now();
        self.last_signature = self.signature();
        shared.bus.send(&Event::Job {
            job: self.summary(),
        });
    }

    fn spec(&self, settings: &Settings) -> JobSpec {
        JobSpec {
            id: self.id,
            kind: self.kind,
            dest: self.dest.clone(),
            roots: self.roots.clone(),
            options: self.options,
            identity: self.identity.clone(),
            scan_done: self.live.scan_done.load(Ordering::Relaxed),
            small_workers: settings.small_workers as usize,
            large_workers: settings.large_workers as usize,
        }
    }

    fn launch(&mut self, shared: &Arc<Shared>) {
        crate::check_invariant!(
            self.run.is_none(),
            "engine.second_pass_for_job",
            "job {} already has a pass running",
            self.id
        );
        let settings = *lock(&shared.settings);
        let spec = Arc::new(self.spec(&settings));
        let run = Arc::new(JobRun::new());
        self.run = Some(Arc::clone(&run));
        self.pass_started = Instant::now();
        self.live.io.read.take();
        self.live.io.write.take();
        self.io_at = Instant::now();
        let shared = Arc::clone(shared);
        let live = Arc::clone(&self.live);
        let id = self.id;
        let started = std::thread::Builder::new()
            .name(format!("job-{id}"))
            .spawn(move || run_pass(shared, spec, run, live));
        if let Err(err) = started {
            log::line(&format!("job {id}: cannot start a pass: {err}"));
        }
    }
}

struct State {
    jobs: BTreeMap<JobId, Entry>,
}

struct Inner {
    shared: Arc<Shared>,
    state: Mutex<State>,
    wake: Condvar,
    inhibitor: Inhibitor,
    closing: AtomicBool,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

fn probe_thread(
    slot: Arc<ProbeSlot>,
    dest: PathBuf,
    expected: Identity,
    roots: Option<Vec<PathBuf>>,
) {
    let result = match identity::of(&dest) {
        Ok(now) if now == expected => {
            let sources_gone =
                roots.is_some_and(|roots| roots.iter().any(|r| fs::symlink_metadata(r).is_err()));
            if sources_gone {
                Probe::Failed(WaitReason::SourceUnreachable)
            } else {
                Probe::Passed
            }
        }
        Ok(_) => Probe::Failed(WaitReason::DestinationChanged),
        Err(err) => Probe::Failed(match classify(&err, Side::Destination, true) {
            ErrorClass::Wait(reason) => reason,
            _ => WaitReason::DestinationUnreachable,
        }),
    };
    *lock(&slot.result) = Some(result);
}

fn spawn_probe(entry: &mut Entry) {
    let slot = Arc::new(ProbeSlot {
        result: Mutex::new(None),
    });
    entry.probe = Some(Arc::clone(&slot));
    let roots = (!entry.live.scan_done.load(Ordering::Relaxed)).then(|| entry.roots.clone());
    let (dest, expected) = (entry.dest.clone(), entry.identity.clone());
    let spawned = std::thread::Builder::new()
        .name("xfer-probe".into())
        .spawn(move || probe_thread(slot, dest, expected, roots));
    if spawned.is_err() {
        entry.probe = None;
    }
}

impl Inner {
    fn tick(&self) {
        let mut state = lock(&self.state);
        let shared = &self.shared;
        let now = now_ms();
        for entry in state.jobs.values_mut() {
            self.advance(entry, shared, now);
        }
        let mut busy: HashSet<String> = state
            .jobs
            .values()
            .filter(|e| matches!(e.state, JobState::Running | JobState::Waiting { .. }))
            .map(|e| e.identity.key())
            .collect();
        for entry in state.jobs.values_mut() {
            if entry.state != JobState::Queued || entry.run.is_some() {
                continue;
            }
            let key = entry.identity.key();
            if entry.force_start || !busy.contains(&key) {
                busy.insert(key);
                entry.force_start = false;
                if entry.apply(shared, JobEvent::Schedule).is_ok() {
                    entry.launch(shared);
                }
            }
        }
        let running = state
            .jobs
            .values()
            .any(|e| e.state == JobState::Running && e.run.is_some());
        self.inhibitor.set(running);
    }

    fn advance(&self, entry: &mut Entry, shared: &Arc<Shared>, now: i64) {
        self.collect_pass(entry, shared, now);
        self.collect_probe(entry, shared, now);
        if let JobState::Waiting { retry_at, .. } = entry.state
            && entry.run.is_none()
            && entry.probe.is_none()
            && now >= retry_at
        {
            spawn_probe(entry);
        }
        if entry.state == JobState::Running
            && entry.run.is_some()
            && entry.probe.is_none()
            && entry.last_identity_check.elapsed() >= IDENTITY_EVERY
        {
            entry.last_identity_check = Instant::now();
            spawn_probe(entry);
        }
        if entry.cleanup && entry.run.is_none() {
            entry.cleanup = false;
            let (shared, dest, id) = (Arc::clone(shared), entry.dest.clone(), entry.id);
            let _ = std::thread::Builder::new()
                .name("xfer-cleanup".into())
                .spawn(move || cleanup_parts(&shared, id, &dest));
        }
        self.meter(entry);
        close_io_window_when_due(entry);
        let changed = entry.signature() != entry.last_signature;
        if changed && entry.last_emit.elapsed() >= TICK {
            entry.emit(shared);
        }
    }

    fn collect_pass(&self, entry: &mut Entry, shared: &Arc<Shared>, now: i64) {
        let Some(run) = &entry.run else { return };
        if !run.finished.load(Ordering::SeqCst) {
            return;
        }
        let outcome = lock(&run.outcome).take();
        let ran_long = entry.pass_started.elapsed() > Duration::from_secs(60);
        entry.run = None;
        let Some(outcome) = outcome else { return };
        if entry.state != JobState::Running {
            return;
        }
        let event = match outcome {
            PassOutcome::Finished { any_failed } => JobEvent::Finish { any_failed },
            PassOutcome::Waiting(reason) => {
                if ran_long {
                    entry.attempts = 0;
                }
                let step = BACKOFF_SECS[entry.attempts.min(BACKOFF_SECS.len() - 1)];
                entry.attempts += 1;
                log::line(&format!("job {} waiting: {reason:?}", entry.id));
                JobEvent::Wait {
                    reason,
                    now,
                    retry_at: now + step * 1000,
                }
            }
            PassOutcome::Paused | PassOutcome::Cancelled | PassOutcome::Shutdown => return,
        };
        let _ = entry.apply(shared, event);
    }

    fn collect_probe(&self, entry: &mut Entry, shared: &Arc<Shared>, now: i64) {
        let Some(slot) = &entry.probe else { return };
        let Some(result) = lock(&slot.result).take() else {
            return;
        };
        entry.probe = None;
        match (entry.state, result) {
            (JobState::Waiting { .. }, Probe::Passed) => {
                if entry.apply(shared, JobEvent::ProbePassed).is_ok() {
                    log::line(&format!("job {} resumed after waiting", entry.id));
                    entry.launch(shared);
                }
            }
            (JobState::Waiting { .. }, Probe::Failed(reason)) => {
                let step = BACKOFF_SECS[entry.attempts.min(BACKOFF_SECS.len() - 1)];
                entry.attempts += 1;
                let _ = entry.apply(
                    shared,
                    JobEvent::Wait {
                        reason,
                        now,
                        retry_at: now + step * 1000,
                    },
                );
            }
            (JobState::Running, Probe::Failed(reason)) => {
                if let Some(run) = &entry.run {
                    run.request_wait(reason);
                }
            }
            _ => {}
        }
    }

    fn meter(&self, entry: &mut Entry) {
        let elapsed = entry.meter_at.elapsed();
        if elapsed < RATE_WINDOW {
            return;
        }
        let bytes = entry.live.bytes_copied.load(Ordering::Relaxed);
        let running = entry.run.is_some() && entry.state == JobState::Running;
        let instant = if running {
            bytes.saturating_sub(entry.meter_bytes) as f64 / elapsed.as_secs_f64()
        } else {
            0.0
        };
        let alpha = 1.0 - (-elapsed.as_secs_f64() / RATE_TIME_CONSTANT).exp();
        entry.rate += (instant - entry.rate) * alpha;
        if entry.rate < 1.0 {
            entry.rate = 0.0;
        }
        entry.meter_bytes = bytes;
        entry.meter_at = Instant::now();
    }
}

fn close_io_window_when_due(entry: &mut Entry) {
    let elapsed = entry.io_at.elapsed();
    if elapsed < IO_WINDOW {
        return;
    }
    let (read_bytes, read_ms) = entry.live.io.read.take();
    let (write_bytes, write_ms) = entry.live.io.write.take();
    let running = entry.run.is_some() && entry.state == JobState::Running;
    let per_sec = |bytes: u64| (bytes as f64 / elapsed.as_secs_f64()) as u64;
    entry.io = running.then(|| IoSample {
        at: now_ms(),
        read_bytes_per_sec: per_sec(read_bytes),
        write_bytes_per_sec: per_sec(write_bytes),
        read_ms,
        write_ms,
    });
    entry.io_at = Instant::now();
}

fn cleanup_parts(shared: &Shared, job: JobId, dest: &Path) {
    for state in [
        ItemState::Copying,
        ItemState::Verifying,
        ItemState::Conflict,
    ] {
        if let Ok(items) = shared.journal.items_in_state(job, state) {
            for item in items {
                worker::remove_part(dest, &item);
            }
        }
    }
}

fn supervisor(inner: &Arc<Inner>) {
    while !inner.closing.load(Ordering::SeqCst) {
        inner.tick();
        let guard = lock(&inner.state);
        let _ = inner.wake.wait_timeout(guard, TICK);
    }
}

fn load_settings(journal: &Journal) -> Settings {
    journal
        .setting("settings")
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn validate_settings(settings: &Settings) -> Result<(), String> {
    if settings.small_workers == 0 || settings.small_workers > 256 {
        return Err("small workers must be between 1 and 256".into());
    }
    if settings.large_workers == 0 || settings.large_workers > 16 {
        return Err("large workers must be between 1 and 16".into());
    }
    Ok(())
}

impl Engine {
    /// Opens the journal in `data_dir`, resumes unfinished jobs and starts the scheduler.
    pub fn open(data_dir: &Path) -> Result<Engine, String> {
        fs::create_dir_all(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
        let journal = Journal::open(&data_dir.join("journal.db")).map_err(|e| e.to_string())?;
        let settings = load_settings(&journal);
        let shared = Arc::new(Shared {
            journal: journal.clone(),
            limiter: Limiter::new(settings.bandwidth_limit),
            bus: Bus::default(),
            settings: Mutex::new(settings),
        });
        let mut jobs = BTreeMap::new();
        for row in journal.load_jobs().map_err(|e| e.to_string())? {
            let mut entry = Entry::from_row(row);
            if matches!(entry.state, JobState::Running | JobState::Waiting { .. }) {
                log::line(&format!("job {} resumes after a restart", entry.id));
                entry.state = JobState::Queued;
                journal.set_job_state(entry.id, JobState::Queued, None);
            }
            jobs.insert(entry.id, entry);
        }
        let inner = Arc::new(Inner {
            shared,
            state: Mutex::new(State { jobs }),
            wake: Condvar::new(),
            inhibitor: Inhibitor::new(),
            closing: AtomicBool::new(false),
            supervisor: Mutex::new(None),
        });
        let runner = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name("xfer-supervisor".into())
            .spawn(move || supervisor(&runner))
            .map_err(|e| e.to_string())?;
        *lock(&inner.supervisor) = Some(handle);
        Ok(Engine { inner })
    }

    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<Event> {
        self.inner.shared.bus.subscribe()
    }

    pub fn settings(&self) -> Settings {
        *lock(&self.inner.shared.settings)
    }

    pub fn set_settings(&self, settings: Settings) -> Result<(), String> {
        validate_settings(&settings)?;
        *lock(&self.inner.shared.settings) = settings;
        self.inner.shared.limiter.set_rate(settings.bandwidth_limit);
        if let Ok(text) = serde_json::to_string(&settings) {
            self.inner.shared.journal.set_setting("settings", &text);
        }
        self.inner.shared.bus.send(&Event::Settings { settings });
        Ok(())
    }

    pub fn is_idle(&self) -> bool {
        !lock(&self.inner.state)
            .jobs
            .values()
            .any(|e| e.state.is_unfinished_work())
    }

    pub fn add_job(
        &self,
        kind: JobKind,
        sources: &[PathBuf],
        dest: &Path,
        options: Option<JobOptions>,
    ) -> Result<JobId, String> {
        if sources.is_empty() {
            return Err("no sources".into());
        }
        for source in sources {
            if !source.is_absolute() {
                return Err(format!("{} is not an absolute path", source.display()));
            }
            fs::symlink_metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
        }
        if !dest.is_absolute() {
            return Err(format!("{} is not an absolute path", dest.display()));
        }
        if fs::metadata(dest).is_err() {
            let parent_exists = dest.parent().is_some_and(|p| fs::metadata(p).is_ok());
            if !parent_exists {
                return Err(format!(
                    "{}: the destination folder does not exist",
                    dest.display()
                ));
            }
            fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
        let identity = identity::of(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        reject_nested(sources, dest)?;
        let settings = self.settings();
        let mut options = options.unwrap_or_else(|| JobOptions::default_for(kind, &settings));
        if kind == JobKind::Move && options.verify == crate::model::Verify::Size {
            options.verify = crate::model::Verify::Hash;
        }
        let job = self
            .inner
            .shared
            .journal
            .add_job(NewJob {
                kind,
                dest: dest.to_path_buf(),
                identity,
                state: JobState::Queued,
                options,
                created_at: now_ms(),
                roots: sources.to_vec(),
            })
            .map_err(|e| e.to_string())?;
        let rows = self
            .inner
            .shared
            .journal
            .load_jobs()
            .map_err(|e| e.to_string())?;
        let row = rows
            .into_iter()
            .find(|r| r.id == job)
            .ok_or("the journal lost the job")?;
        let mut state = lock(&self.inner.state);
        let mut entry = Entry::from_row(row);
        entry.emit(&self.inner.shared);
        state.jobs.insert(job, entry);
        drop(state);
        self.inner.wake.notify_all();
        Ok(job)
    }

    fn with_job<T>(
        &self,
        job: JobId,
        act: impl FnOnce(&mut Entry, &Arc<Shared>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = lock(&self.inner.state);
        let entry = state
            .jobs
            .get_mut(&job)
            .ok_or_else(|| format!("no job {job}"))?;
        let result = act(entry, &self.inner.shared);
        drop(state);
        self.inner.wake.notify_all();
        result
    }

    pub fn pause(&self, job: JobId) -> Result<(), String> {
        self.with_job(job, |entry, shared| {
            entry.apply(shared, JobEvent::Pause)?;
            if let Some(run) = &entry.run {
                run.request_stop(PAUSE);
            }
            Ok(())
        })
    }

    pub fn resume(&self, job: JobId) -> Result<(), String> {
        self.with_job(job, |entry, shared| {
            entry.attempts = 0;
            entry.apply(shared, JobEvent::Resume)
        })
    }

    pub fn retry_now(&self, job: JobId) -> Result<(), String> {
        self.with_job(job, |entry, shared| match entry.state {
            JobState::Waiting { reason, .. } => entry.apply(
                shared,
                JobEvent::Wait {
                    reason,
                    now: now_ms(),
                    retry_at: 0,
                },
            ),
            _ => Err("the job is not waiting".into()),
        })
    }

    pub fn start_now(&self, job: JobId) -> Result<(), String> {
        self.with_job(job, |entry, _| {
            if entry.state == JobState::Queued {
                entry.force_start = true;
                Ok(())
            } else {
                Err("the job is not queued".into())
            }
        })
    }

    pub fn cancel(&self, job: JobId) -> Result<(), String> {
        self.with_job(job, |entry, shared| {
            entry.apply(shared, JobEvent::Cancel)?;
            if let Some(run) = &entry.run {
                run.request_stop(CANCEL);
            }
            entry.cleanup = true;
            Ok(())
        })
    }

    pub fn retry_failed(&self, job: JobId) -> Result<u64, String> {
        self.with_job(job, |entry, shared| {
            if entry.state != JobState::DoneWithErrors {
                return Err("the job has no failed items to retry".into());
            }
            let moved = shared
                .journal
                .retry_failed(entry.id)
                .map_err(|e| e.to_string())?;
            let counters = shared
                .journal
                .recount(entry.id)
                .map_err(|e| e.to_string())?;
            entry.live.reset(&counters, true);
            entry.finished_at = None;
            entry.apply(shared, JobEvent::RetryFailed)?;
            Ok(moved)
        })
    }

    pub fn remove(&self, job: JobId) -> Result<(), String> {
        let mut state = lock(&self.inner.state);
        let entry = state
            .jobs
            .get(&job)
            .ok_or_else(|| format!("no job {job}"))?;
        if !entry.state.is_finished() || entry.run.is_some() {
            return Err("only finished or cancelled jobs can be removed".into());
        }
        state.jobs.remove(&job);
        drop(state);
        self.inner.shared.journal.remove_job(job);
        self.inner.shared.bus.send(&Event::JobRemoved { job });
        Ok(())
    }

    pub fn pause_all(&self) {
        for job in self.job_ids() {
            let _ = self.pause(job);
        }
    }

    pub fn resume_all(&self) {
        for job in self.job_ids() {
            let paused = lock(&self.inner.state)
                .jobs
                .get(&job)
                .is_some_and(|e| e.state == JobState::Paused);
            if paused {
                let _ = self.resume(job);
            }
        }
    }

    fn job_ids(&self) -> Vec<JobId> {
        lock(&self.inner.state).jobs.keys().copied().collect()
    }

    pub fn list_jobs(&self) -> Vec<JobSummary> {
        lock(&self.inner.state)
            .jobs
            .values()
            .map(Entry::summary)
            .collect()
    }

    pub fn items(
        &self,
        job: JobId,
        filter: ItemFilter,
        offset: u64,
        limit: u64,
    ) -> Result<(Vec<ItemView>, u64), String> {
        let dest = self.with_job(job, |entry, _| Ok(entry.dest.clone()))?;
        let (items, total) = self
            .inner
            .shared
            .journal
            .items_page(job, filter, offset, limit.min(5000))
            .map_err(|e| e.to_string())?;
        Ok((
            items.iter().map(|i| worker::view(&dest, i)).collect(),
            total,
        ))
    }

    pub fn resolve(
        &self,
        job: JobId,
        target: ResolveTarget,
        decision: Decision,
    ) -> Result<u64, String> {
        let (dest, run, live) = self.with_job(job, |entry, _| {
            Ok((
                entry.dest.clone(),
                entry.run.clone(),
                Arc::clone(&entry.live),
            ))
        })?;
        let journal = &self.inner.shared.journal;
        let items = match target {
            ResolveTarget::Item { item } => journal
                .item(item)
                .map_err(|e| e.to_string())?
                .filter(|i| i.job == job)
                .into_iter()
                .collect(),
            ResolveTarget::AllConflicts => {
                journal.conflict_items(job).map_err(|e| e.to_string())?
            }
        };
        let mut resolved = 0;
        for mut item in items.into_iter().filter(|i| i.state == ItemState::Conflict) {
            let planned = worker::plan_decision(&dest, &item, decision)
                .map_err(|e| format!("{}: {e}", item.rel.display()))?;
            let size = item.size;
            let mut delta = Delta {
                conflicts: -1,
                ..Delta::default()
            };
            match planned {
                Planned::Skip => {
                    worker::remove_part(&dest, &item);
                    item.state = item
                        .state
                        .on(ItemEvent::Decided { copy: false })
                        .map_err(|e| e.to_string())?;
                    item.error = Some("skipped by decision".into());
                    delta.files_done = 1;
                    delta.bytes_done = i64::try_from(size).unwrap_or(i64::MAX);
                    LiveCounters::add(&live.files_done, 1);
                    LiveCounters::add(&live.bytes_done, size);
                }
                Planned::Copy { decision, dest_rel } => {
                    item.state = item
                        .state
                        .on(ItemEvent::Decided { copy: true })
                        .map_err(|e| e.to_string())?;
                    item.decision = Some(decision);
                    if dest_rel.is_some() {
                        item.dest_rel = dest_rel;
                    }
                    item.error = None;
                }
            }
            LiveCounters::subtract(&live.conflicts, 1);
            journal.write_item(&item, delta);
            if item.state == ItemState::Copying
                && let Some(run) = &run
            {
                run.push_requeue(item.id);
            }
            resolved += 1;
        }
        self.inner.wake.notify_all();
        Ok(resolved)
    }

    pub fn conflict_item(&self, job: JobId, item: ItemId) -> Result<Option<ItemView>, String> {
        let dest = self.with_job(job, |entry, _| Ok(entry.dest.clone()))?;
        Ok(self
            .inner
            .shared
            .journal
            .item(item)
            .map_err(|e| e.to_string())?
            .map(|i| worker::view(&dest, &i)))
    }

    /// Stops every pass at a checkpoint, leaves running jobs marked running so they resume at the next start.
    pub fn shutdown(&self) {
        let inner = &self.inner;
        inner.closing.store(true, Ordering::SeqCst);
        inner.wake.notify_all();
        let handle = lock(&inner.supervisor).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        let runs: Vec<Arc<JobRun>> = lock(&inner.state)
            .jobs
            .values()
            .filter_map(|e| e.run.clone())
            .collect();
        for run in &runs {
            run.request_stop(SHUTDOWN);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while runs.iter().any(|r| !r.finished.load(Ordering::SeqCst)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        inner.inhibitor.set(false);
        inner.shared.journal.close();
    }
}

fn reject_nested(sources: &[PathBuf], dest: &Path) -> Result<(), String> {
    let dest_real = fs::canonicalize(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    for source in sources {
        let is_dir = fs::symlink_metadata(source).is_ok_and(|m| m.is_dir());
        if !is_dir {
            continue;
        }
        let source_real: io::Result<PathBuf> = fs::canonicalize(source);
        if source_real.is_ok_and(|s| dest_real.starts_with(&s)) {
            return Err(format!(
                "the destination is inside {}, which is being copied",
                source.display()
            ));
        }
    }
    Ok(())
}
