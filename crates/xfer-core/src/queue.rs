use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::paths::lock;

/// A blocking queue with an optional capacity. Closing it wakes every waiter.
pub struct WorkQueue<T> {
    items: Mutex<(VecDeque<T>, bool)>,
    changed: Condvar,
    capacity: usize,
}

impl<T> WorkQueue<T> {
    pub fn new(capacity: usize) -> WorkQueue<T> {
        WorkQueue {
            items: Mutex::new((VecDeque::new(), false)),
            changed: Condvar::new(),
            capacity,
        }
    }

    /// Adds an item, waiting while the queue is full. Returns false when the queue closed or `give_up` said so.
    pub fn push(&self, item: T, give_up: impl Fn() -> bool) -> bool {
        let mut guard = lock(&self.items);
        while guard.0.len() >= self.capacity && !guard.1 {
            if give_up() {
                return false;
            }
            guard = self
                .changed
                .wait_timeout(guard, Duration::from_millis(100))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        if guard.1 {
            return false;
        }
        guard.0.push_back(item);
        drop(guard);
        self.changed.notify_all();
        true
    }

    /// Takes the next item, waiting for one. Returns None once the queue is closed and empty.
    pub fn pop(&self) -> Option<T> {
        let mut guard = lock(&self.items);
        loop {
            if let Some(item) = guard.0.pop_front() {
                drop(guard);
                self.changed.notify_all();
                return Some(item);
            }
            if guard.1 {
                return None;
            }
            guard = self
                .changed
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub fn close(&self) {
        lock(&self.items).1 = true;
        self.changed.notify_all();
    }

    pub fn len(&self) -> usize {
        lock(&self.items).0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
