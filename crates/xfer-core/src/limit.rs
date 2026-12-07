use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::paths::lock;

/// A token bucket shared by every worker. A rate of zero means unlimited.
pub struct Limiter {
    rate: AtomicU64,
    state: Mutex<(f64, Instant)>,
}

impl Limiter {
    pub fn new(rate: Option<u64>) -> Limiter {
        Limiter {
            rate: AtomicU64::new(rate.unwrap_or(0)),
            state: Mutex::new((0.0, Instant::now())),
        }
    }

    pub fn set_rate(&self, rate: Option<u64>) {
        self.rate.store(rate.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn acquire(&self, bytes: u64) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let wait = {
            let mut state = lock(&self.state);
            let now = Instant::now();
            let refill = now.duration_since(state.1).as_secs_f64() * rate as f64;
            state.0 = (state.0 + refill).min(rate as f64);
            state.1 = now;
            state.0 -= bytes as f64;
            if state.0 < 0.0 {
                Duration::from_secs_f64(-state.0 / rate as f64)
            } else {
                Duration::ZERO
            }
        };
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}
