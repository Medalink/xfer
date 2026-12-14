use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::{Listener as _, Stream as _};
use interprocess::local_socket::{ListenerNonblockingMode, ListenerOptions, Stream};

use crate::engine::Engine;
use crate::log;
use crate::paths::lock;
use crate::protocol::{Command, Event, EventLine, Reply, Request, Response};
use crate::transport::{Half, socket_name, split};

pub const IDLE_EXIT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub enum ServeEnd {
    AlreadyRunning,
    Stopped,
    Idle,
}

struct Daemon {
    engine: Engine,
    clients: AtomicUsize,
    stop: AtomicBool,
}

fn take_lock(data_dir: &Path) -> Result<Option<File>, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join("daemon.lock"))
        .map_err(|e| format!("daemon.lock: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(err)) => Err(format!("daemon.lock: {err}")),
    }
}

#[cfg(unix)]
fn private_dir(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn private_dir(_path: &Path) {}

#[cfg(unix)]
fn private_socket(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(unix)]
fn clear_stale_socket(data_dir: &Path) -> Result<(), String> {
    let path = data_dir.join("xfer.sock");
    match fs::metadata(&path) {
        Ok(_) => fs::remove_file(&path).map_err(|e| format!("xfer.sock: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("xfer.sock: {e}")),
    }
}

#[cfg(not(unix))]
fn clear_stale_socket(_data_dir: &Path) -> Result<(), String> {
    Ok(())
}

fn trim_log(path: &Path) {
    if fs::metadata(path).is_ok_and(|m| m.len() > 8 * 1024 * 1024) {
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
}

/// Runs the daemon on this thread until it is told to stop or has been idle for `idle_exit`.
pub fn serve(data_dir: &Path, idle_exit: Duration) -> Result<ServeEnd, String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    private_dir(data_dir);
    let Some(_lock) = take_lock(data_dir)? else {
        return Ok(ServeEnd::AlreadyRunning);
    };
    clear_stale_socket(data_dir)?;
    let _ = fs::write(data_dir.join("daemon.pid"), std::process::id().to_string());
    let log_path = data_dir.join("daemon.log");
    trim_log(&log_path);
    log::init(&log_path);
    log::line(&format!("daemon {} starts", env!("CARGO_PKG_VERSION")));
    let engine = Engine::open(data_dir)?;
    let name = socket_name(data_dir).map_err(|e| e.to_string())?;
    let listener = ListenerOptions::new()
        .name(name)
        .reclaim_name(true)
        .nonblocking(ListenerNonblockingMode::Accept)
        .create_sync()
        .map_err(|e| format!("cannot listen: {e}"))?;
    #[cfg(unix)]
    private_socket(&data_dir.join("xfer.sock"));
    let daemon = Arc::new(Daemon {
        engine: engine.clone(),
        clients: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
    });
    let mut idle_since: Option<Instant> = None;
    let end = loop {
        match listener.accept() {
            Ok(stream) => {
                let _ = stream.set_nonblocking(false);
                daemon.clients.fetch_add(1, Ordering::SeqCst);
                let session = Arc::clone(&daemon);
                let spawned = std::thread::Builder::new()
                    .name("xfer-client".into())
                    .spawn(move || {
                        handle(&session, stream);
                        session.clients.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    daemon.clients.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => log::line(&format!("accept failed: {err}")),
        }
        if daemon.stop.load(Ordering::SeqCst) {
            break ServeEnd::Stopped;
        }
        let quiet = engine.is_idle() && daemon.clients.load(Ordering::SeqCst) == 0;
        if quiet {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= idle_exit {
                break ServeEnd::Idle;
            }
        } else {
            idle_since = None;
        }
    };
    log::line(&format!("daemon stops ({end:?})"));
    engine.shutdown();
    Ok(end)
}

fn write_line(send: &Mutex<Half>, line: &str) -> bool {
    let mut guard = lock(send);
    guard
        .write_all(line.as_bytes())
        .and_then(|()| guard.write_all(b"\n"))
        .and_then(|()| guard.flush())
        .is_ok()
}

fn handle(daemon: &Arc<Daemon>, stream: Stream) {
    let (recv, send) = split(stream);
    let send = Arc::new(Mutex::new(send));
    let mut reader = BufReader::new(recv);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let request: Request = match serde_json::from_str(line.trim()) {
            Ok(request) => request,
            Err(err) => {
                let reply = Response::Err {
                    id: 0,
                    error: format!("unreadable request: {err}"),
                };
                if !write_json(&send, &reply) {
                    return;
                }
                continue;
            }
        };
        let id = request.id;
        let subscribe = matches!(request.cmd, Command::Subscribe);
        let shutdown = matches!(request.cmd, Command::Shutdown);
        let events = subscribe.then(|| daemon.engine.subscribe());
        let reply = match run(daemon, request.cmd) {
            Ok(result) => Response::Ok { id, result },
            Err(error) => Response::Err { id, error },
        };
        if !write_json(&send, &reply) {
            return;
        }
        if let Some(events) = events {
            let send = Arc::clone(&send);
            let _ = std::thread::Builder::new()
                .name("xfer-events".into())
                .spawn(move || forward(&events, &send));
        }
        if shutdown {
            daemon.stop.store(true, Ordering::SeqCst);
            return;
        }
    }
}

fn forward(events: &std::sync::mpsc::Receiver<Event>, send: &Mutex<Half>) {
    while let Ok(event) = events.recv() {
        if !write_json(send, &EventLine { event }) {
            return;
        }
    }
}

fn write_json<T: serde::Serialize>(send: &Mutex<Half>, value: &T) -> bool {
    match serde_json::to_string(value) {
        Ok(text) => write_line(send, &text),
        Err(_) => false,
    }
}

fn run(daemon: &Daemon, command: Command) -> Result<Reply, String> {
    let engine = &daemon.engine;
    Ok(match command {
        Command::Hello { .. } => Reply::Hello {
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        Command::AddJob {
            kind,
            sources,
            dest,
            options,
        } => Reply::JobAdded {
            job: engine.add_job(kind, &sources, &dest, options)?,
        },
        Command::Pause { job } => done(engine.pause(job))?,
        Command::Resume { job } => done(engine.resume(job))?,
        Command::RetryNow { job } => done(engine.retry_now(job))?,
        Command::StartNow { job } => done(engine.start_now(job))?,
        Command::Cancel { job } => done(engine.cancel(job))?,
        Command::RetryFailed { job } => done(engine.retry_failed(job).map(|_| ()))?,
        Command::Remove { job } => done(engine.remove(job))?,
        Command::PauseAll => {
            engine.pause_all();
            Reply::Done
        }
        Command::ResumeAll => {
            engine.resume_all();
            Reply::Done
        }
        Command::ListJobs => Reply::Jobs {
            jobs: engine.list_jobs(),
        },
        Command::Items {
            job,
            filter,
            offset,
            limit,
        } => {
            let (items, total) = engine.items(job, filter, offset, limit)?;
            Reply::Items { items, total }
        }
        Command::Resolve {
            job,
            target,
            decision,
        } => done(engine.resolve(job, target, decision).map(|_| ()))?,
        Command::GetSettings => Reply::Settings {
            settings: engine.settings(),
        },
        Command::SetSettings { settings } => done(engine.set_settings(settings))?,
        Command::Subscribe | Command::Shutdown => Reply::Done,
    })
}

fn done(result: Result<(), String>) -> Result<Reply, String> {
    result.map(|()| Reply::Done)
}
