use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::Duration;

use crate::journal::{Counters, Journal};
use crate::limit::Limiter;
use crate::model::Settings;
use crate::paths::lock;
use crate::protocol::{Event, Latency};

const SUBSCRIBER_BACKLOG: usize = 4096;

#[derive(Default)]
pub struct Bus {
    subscribers: Mutex<Vec<SyncSender<Event>>>,
}

impl Bus {
    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = mpsc::sync_channel(SUBSCRIBER_BACKLOG);
        lock(&self.subscribers).push(tx);
        rx
    }

    pub fn send(&self, event: &Event) {
        lock(&self.subscribers).retain(|tx| match tx.try_send(event.clone()) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        });
    }
}

/// Bytes and operation times of one side (reads from the source, writes to the destination) since the last `take`.
pub struct IoSide {
    bytes: AtomicU64,
    ops: AtomicU64,
    nanos: AtomicU64,
    min_nanos: AtomicU64,
    max_nanos: AtomicU64,
}

impl Default for IoSide {
    fn default() -> IoSide {
        IoSide {
            bytes: AtomicU64::new(0),
            ops: AtomicU64::new(0),
            nanos: AtomicU64::new(0),
            min_nanos: AtomicU64::new(u64::MAX),
            max_nanos: AtomicU64::new(0),
        }
    }
}

impl IoSide {
    pub fn record(&self, bytes: u64, took: Duration) {
        let nanos = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.ops.fetch_add(1, Ordering::Relaxed);
        self.nanos.fetch_add(nanos, Ordering::Relaxed);
        self.min_nanos.fetch_min(nanos, Ordering::Relaxed);
        self.max_nanos.fetch_max(nanos, Ordering::Relaxed);
    }

    /// Returns the bytes and operation times since the last call, and starts a new window.
    pub fn take(&self) -> (u64, Option<Latency>) {
        let bytes = self.bytes.swap(0, Ordering::Relaxed);
        let ops = self.ops.swap(0, Ordering::Relaxed);
        let nanos = self.nanos.swap(0, Ordering::Relaxed);
        let min = self.min_nanos.swap(u64::MAX, Ordering::Relaxed);
        let max = self.max_nanos.swap(0, Ordering::Relaxed);
        let to_ms = |n: f64| n / 1_000_000.0;
        let latency = (ops > 0).then(|| Latency {
            avg_ms: to_ms(nanos as f64 / ops as f64),
            min_ms: to_ms(min.min(max) as f64),
            max_ms: to_ms(max as f64),
        });
        (bytes, latency)
    }
}

#[derive(Default)]
pub struct IoCounters {
    pub read: IoSide,
    pub write: IoSide,
}

#[derive(Default)]
pub struct LiveCounters {
    pub io: IoCounters,
    pub files_total: AtomicU64,
    pub bytes_total: AtomicU64,
    pub files_done: AtomicU64,
    pub bytes_done: AtomicU64,
    /// Bytes counted done without being copied (already at the destination, or skipped by a decision), kept out of
    /// the rate.
    pub bytes_skipped: AtomicU64,
    pub files_failed: AtomicU64,
    pub conflicts: AtomicU64,
    pub scan_done: AtomicBool,
}

impl LiveCounters {
    pub fn from_journal(counters: &Counters, scan_done: bool) -> LiveCounters {
        let live = LiveCounters::default();
        live.reset(counters, scan_done);
        live
    }

    pub fn reset(&self, c: &Counters, scan_done: bool) {
        self.files_total.store(c.files_total, Ordering::Relaxed);
        self.bytes_total.store(c.bytes_total, Ordering::Relaxed);
        self.files_done.store(c.files_done, Ordering::Relaxed);
        self.bytes_done.store(c.bytes_done, Ordering::Relaxed);
        self.bytes_skipped.store(0, Ordering::Relaxed);
        self.files_failed.store(c.files_failed, Ordering::Relaxed);
        self.conflicts.store(c.conflicts, Ordering::Relaxed);
        self.scan_done.store(scan_done, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> Counters {
        Counters {
            files_total: self.files_total.load(Ordering::Relaxed),
            bytes_total: self.bytes_total.load(Ordering::Relaxed),
            files_done: self.files_done.load(Ordering::Relaxed),
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            files_failed: self.files_failed.load(Ordering::Relaxed),
            conflicts: self.conflicts.load(Ordering::Relaxed),
        }
    }

    pub fn add(counter: &AtomicU64, amount: u64) {
        counter.fetch_add(amount, Ordering::Relaxed);
    }

    pub fn subtract(counter: &AtomicU64, amount: u64) {
        let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(amount))
        });
    }
}

/// What the engine's threads share: the journal, the bandwidth limiter, the event bus and the settings.
pub struct Shared {
    pub journal: Journal,
    pub limiter: Limiter,
    pub bus: Bus,
    pub settings: Mutex<Settings>,
}
