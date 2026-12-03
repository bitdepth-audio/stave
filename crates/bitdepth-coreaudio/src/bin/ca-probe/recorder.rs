//! Preallocated, lock-free timing capture written from the IOProc.

use std::sync::atomic::{AtomicU64, Ordering};

pub struct Recorder {
    starts: Box<[AtomicU64]>,
    ends: Box<[AtomicU64]>,
    next: AtomicU64,
    /// Bumped at the start of every cycle; workers wake on it.
    pub block: AtomicU64,
    pub block_start: AtomicU64,
}

impl Recorder {
    pub fn new(capacity: usize) -> Self {
        let zeros = || (0..capacity).map(|_| AtomicU64::new(0)).collect();
        Self {
            starts: zeros(),
            ends: zeros(),
            next: AtomicU64::new(0),
            block: AtomicU64::new(0),
            block_start: AtomicU64::new(0),
        }
    }

    /// Called first thing in the callback; returns the slot.
    pub fn begin(&self, now: u64) -> usize {
        self.block_start.store(now, Ordering::Relaxed);
        self.block.fetch_add(1, Ordering::Release);
        let i = self.next.fetch_add(1, Ordering::Relaxed) as usize;
        if let Some(s) = self.starts.get(i) {
            s.store(now, Ordering::Relaxed);
        }
        i
    }

    pub fn end(&self, slot: usize, now: u64) {
        if let Some(e) = self.ends.get(slot) {
            e.store(now, Ordering::Relaxed);
        }
    }

    /// `(start, end)` host times of every recorded cycle.
    pub fn cycles(&self) -> Vec<(u64, u64)> {
        let n = (self.next.load(Ordering::Acquire) as usize).min(self.starts.len());
        (0..n)
            .map(|i| {
                (
                    self.starts[i].load(Ordering::Relaxed),
                    self.ends[i].load(Ordering::Relaxed),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_until_full() {
        let r = Recorder::new(2);
        for t in [10, 20, 30] {
            let s = r.begin(t);
            r.end(s, t + 1);
        }
        assert_eq!(r.cycles(), vec![(10, 11), (20, 21)]);
        assert_eq!(r.block.load(Ordering::Relaxed), 3);
    }
}
