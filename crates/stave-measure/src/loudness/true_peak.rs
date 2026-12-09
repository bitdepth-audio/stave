//! True peak (BS.1770-4 annex 2): the peak of the signal reconstructed
//! between samples, by oversampling with a windowed-sinc interpolator.
//! `tests/true_peak_truth.rs` holds it against signals whose continuous
//! peak is known.

use super::{LevelMeasure, LevelMeter, Outside, StreamSpec};
use crate::level::db;
use stave_dsp::kernel::sinc;
use stave_dsp::primitives::time::history::History;

/// How finely the waveform is reconstructed. The default is BS.1770-4's
/// meter: 4 points per sample, which can miss a tone's crest by half a
/// grid step and so read up to 0.69 dB low at Nyquist (0.17 dB at fs/4).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TruePeak {
    oversampling: usize,
    half_taps: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new(4, 16)
    }
}

impl TruePeak {
    /// 16 points per sample from 32 taps a side, for holding audio to a
    /// ceiling: no tone reads more than 0.05 dB low, and a sharper
    /// interpolator keeps the peaks of content up to 0.45 fs. Ten times
    /// the default's arithmetic.
    pub const FINE: Self = Self::new(16, 32);

    /// A meter reconstructing `oversampling` points per sample (1 reads
    /// the samples alone) from `half_taps` interpolator taps on each
    /// side of a point. Panics when either is zero.
    pub const fn new(oversampling: usize, half_taps: usize) -> Self {
        assert!(oversampling > 0, "at least the samples themselves");
        assert!(half_taps > 0, "an interpolator has taps");
        Self {
            oversampling,
            half_taps,
        }
    }

    /// Points reconstructed per sample.
    pub const fn oversampling(&self) -> usize {
        self.oversampling
    }

    /// Interpolator taps on each side of a reconstructed point.
    pub const fn half_taps(&self) -> usize {
        self.half_taps
    }
}

impl LevelMeasure for TruePeak {
    fn name(&self) -> &'static str {
        "true-peak"
    }

    fn meter(&self, stream: &StreamSpec) -> Box<dyn LevelMeter> {
        let taps = 2 * self.half_taps;
        // BS.1770-4's interpolator, the one stave-dsp's limiter holds
        // its ceiling with: a kernel per point between two samples.
        let mut kernels = vec![0.0; (self.oversampling - 1) * taps];
        for (p, kernel) in kernels.chunks_exact_mut(taps).enumerate() {
            sinc::true_peak(kernel, (p + 1) as f64 / self.oversampling as f64);
        }
        Box::new(TruePeakMeter {
            kernels,
            half_taps: self.half_taps,
            history: vec![History::new(taps); stream.channels],
            outside: stream.outside,
            frames: 0,
            peak: None,
        })
    }
}

/// Partial sums [`dot`] keeps side by side.
const LANES: usize = 8;

/// Σ aᵢ·bᵢ as [`LANES`] interleaved partial sums: vector arithmetic,
/// where one running sum must be added a term at a time.
fn dot(a: &[f64], b: &[f64]) -> f64 {
    let (a, b) = (a.chunks_exact(LANES), b.chunks_exact(LANES));
    let rest: f64 = a
        .remainder()
        .iter()
        .zip(b.remainder())
        .map(|(a, b)| a * b)
        .sum();
    let mut sums = [0.0; LANES];
    for (a, b) in a.zip(b) {
        for ((sum, a), b) in sums.iter_mut().zip(a).zip(b) {
            *sum += a * b;
        }
    }
    sums.iter().sum::<f64>() + rest
}

/// After sample `n` arrives, the points between `n − half_taps` and the
/// next sample are known. `kernels` holds one kernel of `2 · half_taps`
/// taps per point, end to end.
#[derive(Clone)]
struct TruePeakMeter {
    kernels: Vec<f64>,
    half_taps: usize,
    history: Vec<History>,
    outside: Outside,
    frames: u64,
    peak: Option<f64>,
}

impl TruePeakMeter {
    fn advance(&mut self, channel: usize, frame: u64, x: f64) {
        let recent = self.history[channel].push(x);
        let mut loudest = self.peak.unwrap_or(0.0).max(x.abs());
        let first_point = match self.outside {
            Outside::Silence => self.half_taps,
            Outside::Unknown => 2 * self.half_taps - 1,
        };
        if frame >= first_point as u64 {
            for kernel in self.kernels.chunks_exact(2 * self.half_taps) {
                loudest = loudest.max(dot(kernel, recent).abs());
            }
        }
        self.peak = Some(loudest);
    }

    /// The points still waiting on future samples, read against silence.
    fn flushed(&self) -> Self {
        let mut done = self.clone();
        for channel in 0..done.history.len() {
            for i in 0..self.half_taps as u64 {
                done.advance(channel, self.frames + i, 0.0);
            }
        }
        done
    }
}

impl LevelMeter for TruePeakMeter {
    fn push(&mut self, block: &[&[f32]]) {
        let frames = block.iter().map(|c| c.len()).min().unwrap_or(0);
        for (channel, samples) in block.iter().enumerate().take(self.history.len()) {
            for (i, &x) in samples[..frames].iter().enumerate() {
                let x = if x.is_finite() { f64::from(x) } else { 0.0 };
                self.advance(channel, self.frames + i as u64, x);
            }
        }
        self.frames += frames as u64;
    }

    fn level(&self) -> Option<f64> {
        if self.frames == 0 {
            return None;
        }
        match self.outside {
            Outside::Silence => self.flushed().peak.map(db),
            Outside::Unknown => self.peak.map(db),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_peak_between_samples() {
        // A quarter-rate sine at 45°: every sample sits at ±0.707 of a
        // full-scale waveform. Faded in and out, so its edges add no
        // overshoot of their own.
        let n = 9_600;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let edge = (i.min(n - 1 - i) as f64 / 2_400.0).min(1.0);
                let phase = std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4;
                (edge * phase.sin()) as f32
            })
            .collect();
        let sample_peak = crate::loudness::Peak.measure(&[&x], 48_000.0).unwrap();
        let true_peak = TruePeak::default().measure(&[&x], 48_000.0).unwrap();
        assert!((sample_peak + 3.01).abs() < 0.01, "{sample_peak}");
        assert!(true_peak.abs() < 0.05, "{true_peak}");
    }

    #[test]
    fn a_window_cut_from_a_stream_has_no_edges_of_its_own() {
        // Cut at the crests of a steady 1 kHz sine: with silence outside
        // the cuts are steps that overshoot; with the stream unknown
        // outside they are not there.
        let x: Vec<f32> = (0..4_800)
            .map(|i| (0.5 * (std::f64::consts::TAU * 1_000.0 * i as f64 / 48_000.0).cos()) as f32)
            .collect();
        let read = |outside| {
            let mut meter = TruePeak::default().meter(&StreamSpec {
                channels: 1,
                sample_rate: 48_000.0,
                outside,
            });
            meter.push(&[&x]);
            meter.level().unwrap()
        };
        let steady = db(0.5);
        assert!((read(Outside::Unknown) - steady).abs() < 0.01);
        assert!(read(Outside::Silence) > steady + 0.1);
    }

    #[test]
    fn the_dot_product_takes_every_term_of_any_length() {
        for len in [0, 1, 7, 8, 9, 32, 43] {
            let a: Vec<f64> = (0..len).map(f64::from).collect();
            let b: Vec<f64> = (0..len).map(|i| f64::from(i % 3) - 1.0).collect();
            let in_order: f64 = a.iter().zip(&b).map(|(a, b)| a * b).sum();
            assert_eq!(dot(&a, &b), in_order, "{len} terms");
        }
    }

    #[test]
    #[should_panic(expected = "an interpolator has taps")]
    fn a_meter_without_taps_is_refused() {
        let _ = TruePeak::new(4, 0);
    }

    #[test]
    fn never_below_the_sample_peak() {
        let x = [0.0f32, 0.9, -0.3, 0.0];
        let tp = TruePeak::default().measure(&[&x], 48_000.0).unwrap();
        assert!(tp >= db(f64::from(0.9f32)));
    }
}
