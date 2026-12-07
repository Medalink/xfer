use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use xfer_core::client::{Client, ClientError};
use xfer_core::model::JobId;
use xfer_core::paths::lock;
use xfer_core::protocol::{Command, Event, JobSummary, Reply};

use crate::notify::{self, Note};
use crate::tray;

const RECONNECT_AFTER_LOSS: Duration = Duration::from_millis(500);
const RECONNECT_AFTER_FAILURE: Duration = Duration::from_secs(2);
const HALT_POLL: Duration = Duration::from_millis(250);

/// The app's side of the daemon connection: one request client, one event subscription that reconnects by itself,
/// and a copy of every job for the tray and the close decision.
pub struct Bridge {
    xfer_exe: PathBuf,
    client: Mutex<Option<Client>>,
    jobs: Mutex<BTreeMap<JobId, JobSummary>>,
    connected: AtomicBool,
    halted: AtomicBool,
    notify_on_finish: AtomicBool,
}

impl Bridge {
    pub fn new(xfer_exe: PathBuf) -> Bridge {
        Bridge {
            xfer_exe,
            client: Mutex::new(None),
            jobs: Mutex::new(BTreeMap::new()),
            connected: AtomicBool::new(false),
            halted: AtomicBool::new(false),
            notify_on_finish: AtomicBool::new(false),
        }
    }

    pub fn xfer_exe(&self) -> &std::path::Path {
        &self.xfer_exe
    }

    /// Sends one command, connecting (and starting the daemon) first when no connection is open, and once more when
    /// the open one turns out to be dead.
    pub fn request(&self, cmd: &Command) -> Result<Reply, String> {
        let mut slot = lock(&self.client);
        let mut failure = String::new();
        for _ in 0..2 {
            if self.halted.load(Ordering::SeqCst) {
                return Err("xfer is updating".to_owned());
            }
            if slot.is_none() {
                match Client::connect_or_spawn(&self.xfer_exe) {
                    Ok(client) => *slot = Some(client),
                    Err(err) => return Err(err.to_string()),
                }
            }
            let Some(client) = slot.as_mut() else {
                continue;
            };
            match client.request(cmd.clone()) {
                Ok(reply) => return Ok(reply),
                Err(ClientError::Server(why)) => return Err(why),
                Err(err) => {
                    failure = err.to_string();
                    *slot = None;
                }
            }
        }
        Err(failure)
    }

    /// Stops all connecting, so a daemon that is shutting down for an update is not started again.
    pub fn halt(&self) {
        self.halted.store(true, Ordering::SeqCst);
        *lock(&self.client) = None;
    }

    pub fn resume(&self) {
        self.halted.store(false, Ordering::SeqCst);
    }

    pub fn has_unfinished(&self) -> bool {
        lock(&self.jobs)
            .values()
            .any(|job| !job.state.is_finished())
    }

    /// The tray tooltip: how many transfers are unfinished and how far along they are together.
    pub fn summary(&self) -> String {
        let jobs = lock(&self.jobs);
        let (mut count, mut done, mut total) = (0_u64, 0_u64, 0_u64);
        for job in jobs.values().filter(|job| !job.state.is_finished()) {
            count += 1;
            done += job.bytes_done;
            total += job.bytes_total;
        }
        match (count, (done * 100).checked_div(total)) {
            (0, _) => "xfer".to_owned(),
            (_, Some(percent)) => format!(
                "xfer: {count} {}, {}%",
                if count == 1 { "transfer" } else { "transfers" },
                percent.min(100)
            ),
            (_, None) => format!(
                "xfer: {count} {}",
                if count == 1 { "transfer" } else { "transfers" }
            ),
        }
    }

    fn replace_jobs(&self, jobs: Vec<JobSummary>) {
        *lock(&self.jobs) = jobs.into_iter().map(|job| (job.id, job)).collect();
    }

    fn apply(&self, event: &Event) -> Option<Note> {
        match event {
            Event::Job { job } => {
                let before = lock(&self.jobs).insert(job.id, job.clone());
                let was_working = before.is_some_and(|before| !before.state.is_finished());
                if was_working && self.notify_on_finish.load(Ordering::SeqCst) {
                    return notify::finished(job);
                }
            }
            Event::JobRemoved { job } => {
                lock(&self.jobs).remove(job);
            }
            Event::Settings { settings } => {
                self.notify_on_finish
                    .store(settings.notify_on_finish, Ordering::SeqCst);
            }
            Event::Conflict { .. } => {}
        }
        None
    }

    fn set_connected(&self, app: &AppHandle, connected: bool) {
        if self.connected.swap(connected, Ordering::SeqCst) != connected {
            let _ = app.emit("xfer-connection", json!({ "connected": connected }));
        }
    }
}

/// Keeps one subscription to the daemon open for the life of the app, emitting `xfer-event` for every event and
/// `xfer-connection` on each change.
pub fn spawn_events(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("xfer-events".to_owned())
        .spawn(move || event_loop(&app));
}

fn event_loop(app: &AppHandle) {
    let bridge = app.state::<std::sync::Arc<Bridge>>();
    loop {
        if bridge.halted.load(Ordering::SeqCst) {
            std::thread::sleep(HALT_POLL);
            continue;
        }
        match Client::connect_or_spawn(&bridge.xfer_exe).and_then(Client::subscribe) {
            Ok(events) => {
                bridge.set_connected(app, true);
                if let Ok(Reply::Jobs { jobs }) = bridge.request(&Command::ListJobs) {
                    bridge.replace_jobs(jobs);
                    tray::refresh(app);
                }
                if let Ok(Reply::Settings { settings }) = bridge.request(&Command::GetSettings) {
                    bridge
                        .notify_on_finish
                        .store(settings.notify_on_finish, Ordering::SeqCst);
                }
                for event in events {
                    let Ok(event) = event else {
                        break;
                    };
                    if let Some(note) = bridge.apply(&event) {
                        notify::show(app, &note);
                    }
                    tray::refresh(app);
                    let _ = app.emit("xfer-event", &event);
                }
                bridge.set_connected(app, false);
                std::thread::sleep(RECONNECT_AFTER_LOSS);
            }
            Err(_) => {
                bridge.set_connected(app, false);
                std::thread::sleep(RECONNECT_AFTER_FAILURE);
            }
        }
    }
}
