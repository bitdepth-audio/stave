//! A node's meter: the audio side raises its peak and counts its bad blocks, the UI reads them.

use std::sync::atomic::{AtomicU32, Ordering};

/// What the engine saw of one node: the largest absolute sample of its
/// output since the UI last took it, and how many of its blocks were not
/// finite (its output, or the sum of its inputs).
///
/// Non-negative finite `f32` bit patterns order the same as the floats,
/// so recording is an integer `fetch_max`.
#[derive(Debug, Default)]
pub struct PeakMeter {
    peak: AtomicU32,
    non_finite: AtomicU32,
}

impl PeakMeter {
    /// A meter at zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Raise the meter to `peak` if higher. Lock-free, never allocates.
    #[inline]
    pub fn record(&self, peak: f32) {
        if !(peak > 0.0 && peak.is_finite()) {
            return;
        }
        let bits = peak.to_bits();
        if bits > self.peak.load(Ordering::Relaxed) {
            self.peak.fetch_max(bits, Ordering::Relaxed);
        }
    }

    /// Read the peak and reset it to zero.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }

    /// Count one block whose output, or whose summed input, held a NaN or
    /// an infinity (the engine played zeros for it). Lock-free, never
    /// allocates.
    #[inline]
    pub fn record_non_finite(&self) {
        self.non_finite.fetch_add(1, Ordering::Relaxed);
    }

    /// Blocks counted by [`record_non_finite`](Self::record_non_finite)
    /// since the meter was made (a recompile keeps a node's meter).
    pub fn non_finite(&self) -> u32 {
        self.non_finite.load(Ordering::Relaxed)
    }
}
