use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use crate::paths::{lock, now_ms};

static SINK: OnceLock<Mutex<File>> = OnceLock::new();

/// Sends daemon log lines to `path`. Without a sink, lines are dropped.
pub fn init(path: &Path) {
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = SINK.set(Mutex::new(file));
    }
}

pub fn line(message: &str) {
    if let Some(sink) = SINK.get() {
        let mut file = lock(sink);
        let _ = writeln!(file, "{} {message}", now_ms());
    }
}
