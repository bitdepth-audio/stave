//! A peak meter as one atomic: the audio side raises it, the UI takes it.

use std::sync::atomic::{AtomicU32, Ordering};

/// The largest absolute sample seen since the UI last took it.
///
/// Non-negative finite `f32` bit patterns order the same as the floats,
/// so recording is an integer `fetch_max`.
#[derive(Debug, Default)]
pub struct PeakMeter(AtomicU32);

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
        if bits > self.0.load(Ordering::Relaxed) {
            self.0.fetch_max(bits, Ordering::Relaxed);
        }
    }

    /// Read the peak and reset it to zero.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }

    /// Read the peak without resetting it.
    pub fn peek(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}
