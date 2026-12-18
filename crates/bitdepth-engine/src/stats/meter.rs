//! A node's meter: the audio side raises its peak and counts its bad blocks, the UI reads them.

use std::sync::atomic::{AtomicU32, Ordering};

/// What the engine saw of one node: the largest absolute sample of its
/// output since each reader last took it, and how many of its blocks were
/// not finite (its output, or the sum of its inputs).
///
/// Two independent readers: the UI's frame loop ([`take`](Self::take))
/// and tools polling over HTTP or scripts ([`take_probe`](Self::take_probe)).
/// Each reads and resets its own slot, so `GET /api/meters` never zeroes
/// the peak the mixer is about to draw.
///
/// Non-negative finite `f32` bit patterns order the same as the floats,
/// so recording is an integer `fetch_max`.
#[derive(Debug, Default)]
pub struct PeakMeter {
    peak: AtomicU32,
    probe: AtomicU32,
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
        if bits > self.probe.load(Ordering::Relaxed) {
            self.probe.fetch_max(bits, Ordering::Relaxed);
        }
    }

    /// Read the UI's peak and reset it to zero.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }

    /// Read the tools' peak (HTTP API, scripts) and reset it to zero,
    /// leaving the UI's untouched.
    pub fn take_probe(&self) -> f32 {
        f32::from_bits(self.probe.swap(0, Ordering::Relaxed))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_reading_the_meter_does_not_steal_the_uis_peak() {
        let m = PeakMeter::new();
        m.record(0.5);
        assert_eq!(m.take_probe(), 0.5);
        assert_eq!(m.take_probe(), 0.0, "the probe's slot resets");
        assert_eq!(m.take(), 0.5, "the UI still sees the peak");
        assert_eq!(m.take(), 0.0);
        m.record(0.25);
        assert_eq!(m.take(), 0.25);
        assert_eq!(m.take_probe(), 0.25, "and the other way round");
    }
}
