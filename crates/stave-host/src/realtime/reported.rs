//! Latency and tail, read on the main thread, served to the audio half.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::instance::Tail;

/// What a plugin last reported about its latency and tail. Formats
/// whose queries are main-thread calls (VST3 `getLatencySamples`, CLAP
/// `latency.get`) have the controller write here and the processor read
/// it lock-free.
#[derive(Debug, Default)]
pub struct Reported {
    latency: AtomicU32,
    /// Frames; `u32::MAX` = infinite.
    tail: AtomicU32,
}

impl Reported {
    pub fn new(latency: u32, tail: Tail) -> Self {
        let r = Self::default();
        r.set_latency(latency);
        r.set_tail(tail);
        r
    }

    pub fn latency(&self) -> u32 {
        self.latency.load(Ordering::Acquire)
    }

    /// Store `frames`; whether it differs from what was there.
    pub fn set_latency(&self, frames: u32) -> bool {
        self.latency.swap(frames, Ordering::AcqRel) != frames
    }

    pub fn tail(&self) -> Tail {
        match self.tail.load(Ordering::Acquire) {
            u32::MAX => Tail::Infinite,
            n => Tail::Samples(n),
        }
    }

    /// Store `tail`; whether it differs from what was there.
    pub fn set_tail(&self, tail: Tail) -> bool {
        let raw = match tail {
            Tail::Infinite => u32::MAX,
            Tail::Samples(n) => n.min(u32::MAX - 1),
        };
        self.tail.swap(raw, Ordering::AcqRel) != raw
    }
}
