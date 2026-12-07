use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::log;

const RECORD_CAP: usize = 16;

static VIOLATIONS: AtomicU64 = AtomicU64::new(0);
static RECORDED: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[macro_export]
macro_rules! check_invariant {
    ($cond:expr, $code:literal) => {
        $crate::invariant::check($cond, $code, file!(), line!(), String::new)
    };
    ($cond:expr, $code:literal, $($detail:tt)+) => {
        $crate::invariant::check($cond, $code, file!(), line!(), || format!($($detail)+))
    };
}

pub fn check(
    holds: bool,
    code: &'static str,
    file: &'static str,
    line: u32,
    detail: impl FnOnce() -> String,
) -> bool {
    if !holds {
        record(code, file, line, &detail());
    }
    holds
}

fn record(code: &str, file: &str, line: u32, detail: &str) {
    VIOLATIONS.fetch_add(1, Ordering::Relaxed);
    let event = serde_json::json!({
        "code": code,
        "at": format!("{file}:{line}"),
        "detail": detail,
    });
    let text = format!("INVARIANT_VIOLATION {event}");
    log::line(&text);
    if let Ok(mut list) = RECORDED.lock()
        && list.len() < RECORD_CAP
    {
        list.push(text);
    }
}

/// How many invariants have failed in this process.
pub fn violations() -> u64 {
    VIOLATIONS.load(Ordering::Relaxed)
}

/// The first recorded `INVARIANT_VIOLATION` line at or after `index` (up to `RECORD_CAP` stored).
pub fn violation_at(index: u64) -> Option<String> {
    let idx = usize::try_from(index).ok()?;
    RECORDED.lock().ok()?.get(idx).cloned()
}
