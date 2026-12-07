use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};

use crate::journal::{Counters, Journal};
use crate::limit::Limiter;
use crate::model::Settings;
use crate::paths::lock;
use crate::protocol::Event;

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

#[derive(Default)]
pub struct LiveCounters {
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
