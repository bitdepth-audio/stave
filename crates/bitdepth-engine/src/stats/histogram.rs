//! Lock-free histogram of per-block deadline utilisation.

use std::sync::atomic::{AtomicU64, Ordering};

/// Buckets per unit of utilisation (0.001 resolution).
const PER_UNIT: f64 = 1000.0;
/// Linear buckets cover 0..4.0; one more catches everything above.
const BUCKETS: usize = 4000;

/// Per-block utilisation (callback wall time / block period), recorded
/// with relaxed atomic adds from the audio thread and read by the UI.
pub struct UtilHistogram {
    buckets: Box<[AtomicU64]>,
    blocks: AtomicU64,
    sum_ppm: AtomicU64,
    max_ppm: AtomicU64,
    xruns: AtomicU64,
    ema_ppm: AtomicU64,
    non_finite_inputs: AtomicU64,
}

/// A summary of the histogram.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UtilStats {
    /// Blocks recorded.
    pub blocks: u64,
    /// Mean utilisation.
    pub mean: f64,
    /// 99th percentile (upper bucket edge, 0.001 resolution).
    pub p99: f64,
    /// 99.9th percentile.
    pub p999: f64,
    /// Largest single block.
    pub max: f64,
    /// Blocks whose utilisation exceeded 1.0 (missed the deadline).
    pub xruns: u64,
    /// Blocks in which a device input held a NaN or an infinity (the
    /// graph was given zeros for that channel).
    pub non_finite_inputs: u64,
}

impl Default for UtilHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl UtilHistogram {
    /// An empty histogram.
    pub fn new() -> Self {
        Self {
            buckets: (0..=BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            blocks: AtomicU64::new(0),
            sum_ppm: AtomicU64::new(0),
            max_ppm: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            ema_ppm: AtomicU64::new(0),
            non_finite_inputs: AtomicU64::new(0),
        }
    }

    /// Record one block's utilisation. Lock-free, never allocates.
    pub fn record(&self, util: f64) {
        let util = if util.is_finite() { util.max(0.0) } else { 0.0 };
        let i = ((util * PER_UNIT) as usize).min(BUCKETS);
        self.buckets[i].fetch_add(1, Ordering::Relaxed);
        let ppm = (util * 1e6) as u64;
        self.sum_ppm.fetch_add(ppm, Ordering::Relaxed);
        self.max_ppm.fetch_max(ppm, Ordering::Relaxed);
        let prev = self.ema_ppm.load(Ordering::Relaxed);
        let next = if prev == 0 {
            ppm
        } else {
            (prev.saturating_mul(31).saturating_add(ppm)) >> 5
        };
        self.ema_ppm.store(next, Ordering::Relaxed);
        if util > 1.0 {
            self.xruns.fetch_add(1, Ordering::Relaxed);
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one block whose device input was not finite. Lock-free,
    /// never allocates.
    #[inline]
    pub fn record_non_finite_input(&self) {
        self.non_finite_inputs.fetch_add(1, Ordering::Relaxed);
    }

    /// Smoothed real-time DSP load (callback wall time / block period, 0.0..1.0+).
    pub fn current(&self) -> f64 {
        self.ema_ppm.load(Ordering::Relaxed) as f64 / 1e6
    }

    /// Summarise everything recorded so far.
    pub fn snapshot(&self) -> UtilStats {
        let counts: Vec<u64> = self
            .buckets
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .collect();
        let total: u64 = counts.iter().sum();
        let max = self.max_ppm.load(Ordering::Relaxed) as f64 / 1e6;
        if total == 0 {
            return UtilStats::default();
        }
        let pct = |q: f64| -> f64 {
            let rank = ((q * total as f64).ceil() as u64).max(1);
            let mut seen = 0;
            for (i, &n) in counts.iter().enumerate() {
                seen += n;
                if seen >= rank {
                    return if i == BUCKETS {
                        max
                    } else {
                        ((i + 1) as f64 / PER_UNIT).min(max)
                    };
                }
            }
            max
        };
        UtilStats {
            blocks: total,
            mean: self.sum_ppm.load(Ordering::Relaxed) as f64 / 1e6 / total as f64,
            p99: pct(0.99),
            p999: pct(0.999),
            max,
            xruns: self.xruns.load(Ordering::Relaxed),
            non_finite_inputs: self.non_finite_inputs.load(Ordering::Relaxed),
        }
    }

    /// Clear every count (racing a concurrent record may keep that block).
    pub fn reset(&self) {
        for b in self.buckets.iter() {
            b.store(0, Ordering::Relaxed);
        }
        for a in [
            &self.blocks,
            &self.sum_ppm,
            &self.max_ppm,
            &self.xruns,
            &self.non_finite_inputs,
        ] {
            a.store(0, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UtilHistogram;

    #[test]
    fn percentiles_and_xruns() {
        let h = UtilHistogram::new();
        for _ in 0..990 {
            h.record(0.25);
        }
        for _ in 0..9 {
            h.record(0.6);
        }
        h.record(1.5);
        let s = h.snapshot();
        assert_eq!(s.blocks, 1000);
        assert!((s.p99 - 0.251).abs() < 1e-9, "{s:?}");
        assert!((s.p999 - 0.601).abs() < 1e-9, "{s:?}");
        assert!((s.max - 1.5).abs() < 1e-9);
        assert_eq!(s.xruns, 1);
        h.reset();
        assert_eq!(h.snapshot().blocks, 0);
    }
}
