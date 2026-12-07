use std::sync::Mutex;

use crate::paths::lock;

/// Keeps the machine awake while held. Acquiring twice is the same as acquiring once.
pub struct Inhibitor {
    held: Mutex<Option<Hold>>,
}

impl Default for Inhibitor {
    fn default() -> Inhibitor {
        Inhibitor::new()
    }
}

impl Inhibitor {
    pub fn new() -> Inhibitor {
        Inhibitor {
            held: Mutex::new(None),
        }
    }

    pub fn set(&self, wanted: bool) {
        let mut held = lock(&self.held);
        if wanted && held.is_none() {
            *held = Hold::acquire();
        } else if !wanted {
            *held = None;
        }
    }

    pub fn is_held(&self) -> bool {
        lock(&self.held).is_some()
    }
}

#[cfg(windows)]
struct Hold {
    release: std::sync::mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl Hold {
    fn acquire() -> Option<Hold> {
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("xfer-inhibit".into())
            .spawn(move || {
                // SAFETY: SetThreadExecutionState only reads its flag argument.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                let _ = wait.recv();
                // SAFETY: as above; this clears the request made on this same thread.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            })
            .ok()?;
        Some(Hold {
            release,
            thread: Some(thread),
        })
    }
}

#[cfg(windows)]
impl Drop for Hold {
    fn drop(&mut self) {
        let _ = self.release.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(unix)]
struct Hold {
    child: std::process::Child,
}

#[cfg(unix)]
impl Hold {
    fn acquire() -> Option<Hold> {
        use std::process::{Command, Stdio};
        let pid = std::process::id().to_string();
        let mut command = if cfg!(target_os = "macos") {
            let mut c = Command::new("caffeinate");
            c.args(["-i", "-w", &pid]);
            c
        } else {
            let mut c = Command::new("systemd-inhibit");
            c.args([
                "--what=sleep",
                "--who=xfer",
                "--why=file transfer",
                "--mode=block",
                "sh",
                "-c",
                "while kill -0 \"$1\" 2>/dev/null; do sleep 5; done",
                "xfer-inhibit",
                &pid,
            ]);
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
            .map(|child| Hold { child })
    }
}

#[cfg(unix)]
impl Drop for Hold {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
