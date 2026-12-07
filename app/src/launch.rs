use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use xfer_core::paths::lock;

use crate::tray;

const LISTENERS_READY: Duration = Duration::from_millis(400);

/// What `xfer prompt` hands the destination prompt: the paths, and the action its flag preselects.
#[derive(Clone, Serialize)]
pub struct Opened {
    paths: Vec<String>,
    kind: Option<&'static str>,
}

/// Paths the app was started with, held until the webview can hear them.
#[derive(Default)]
pub struct Launch(Mutex<Option<Opened>>);

impl Launch {
    pub fn hold(&self, opened: Opened) {
        if !opened.paths.is_empty() {
            *lock(&self.0) = Some(opened);
        }
    }
}

/// The paths among a command line's arguments, made absolute against `base`, and the action of the last `--copy` or
/// `--move` flag; the program name is skipped.
pub fn opened_from<I: IntoIterator<Item = OsString>>(args: I, base: &Path) -> Opened {
    let mut kind = None;
    let mut paths = Vec::new();
    for arg in args.into_iter().skip(1) {
        if arg == "--copy" {
            kind = Some("copy");
        } else if arg == "--move" {
            kind = Some("move");
        } else {
            paths.push(base.join(arg).to_string_lossy().into_owned());
        }
    }
    Opened { paths, kind }
}

/// Sends the held start-up paths to the webview, after its first request told us it is up.
pub fn release(app: &AppHandle) {
    let held = lock(&app.state::<Launch>().0).take();
    if let Some(opened) = held {
        let app = app.clone();
        let _ = std::thread::Builder::new()
            .name("xfer-open-paths".to_owned())
            .spawn(move || {
                std::thread::sleep(LISTENERS_READY);
                let _ = app.emit("xfer-open-paths", opened);
            });
    }
}

/// A second launch: focus the window and put its paths on the prompt.
pub fn forward(app: &AppHandle, args: Vec<String>, cwd: &str) {
    let opened = opened_from(args.into_iter().map(OsString::from), Path::new(cwd));
    tray::show_main(app);
    if !opened.paths.is_empty() {
        let _ = app.emit("xfer-open-paths", opened);
    }
}
