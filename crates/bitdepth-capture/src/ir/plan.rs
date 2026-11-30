//! **Plan** — what an impulse-response capture plays.
//!
//! The signal is `repetitions` periods back to back; each period is one
//! sweep followed by `tail_seconds` of silence:
//!
//! ```text
//! | sweep 1 | tail | sweep 2 | tail | … | sweep N | tail |
//! ```

use super::Options;
use crate::deconvolve::Band;
use crate::level;
use crate::segment::{Role, Segment};
use crate::sweep::Sweep;

/// The signal id written to `capture.json`.
pub const SIGNAL_ID: &str = "ess-v1";

/// A planned impulse-response capture at one sample rate.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    sample_rate: u32,
    options: Options,
    sweep: Sweep,
    sweep_frames: usize,
    period: usize,
}

impl Plan {
    /// Plan a capture; fails on options that cannot be played at
    /// `sample_rate`.
    pub fn new(sample_rate: u32, options: Options) -> Result<Self, String> {
        options.validate(sample_rate)?;
        let sweep = Sweep {
            start_hz: options.start_hz,
            end_hz: options.end_hz,
            seconds: options.sweep_seconds,
            fade_in: options.fade_in_seconds,
            fade_out: options.fade_out_seconds,
            amplitude: level::amplitude(options.level_dbfs),
        };
        let sr = f64::from(sample_rate);
        let sweep_frames = sweep.frames(sr);
        let period = sweep_frames + (options.tail_seconds * sr).round() as usize;
        Ok(Self {
            sample_rate,
            options,
            sweep,
            sweep_frames,
            period,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Frames from one sweep's start to the next.
    pub fn period(&self) -> usize {
        self.period
    }

    /// The signal's length, frames.
    pub fn len(&self) -> usize {
        self.period * self.options.repetitions
    }

    /// Never: a plan has at least two sweeps.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// What to play: mono, `len()` frames.
    pub fn signal(&self) -> Vec<f32> {
        let one = self.sweep_samples();
        let mut out = vec![0.0f32; self.len()];
        for k in 0..self.options.repetitions {
            out[k * self.period..k * self.period + one.len()].copy_from_slice(&one);
        }
        out
    }

    /// One sweep per segment (`sweep_1` …), each with its tail.
    pub fn segments(&self) -> Vec<Segment> {
        (0..self.options.repetitions)
            .map(|k| Segment {
                name: format!("sweep_{}", k + 1),
                start: k * self.period,
                len: self.period,
                role: Role::Train,
            })
            .collect()
    }

    /// The flat band, Hz: `start_hz` to `end_hz / 1.15`, where the
    /// response is exact up to the low cut. Above it a smooth skirt
    /// band-limits the response to `end_hz` (so it rings only a few
    /// frames before the onset).
    pub fn flat_band(&self) -> (f64, f64) {
        self.band().flat()
    }

    /// Run the analysis's low cut over `x`: the causal second-order
    /// Butterworth high-pass at `start_hz / 2` every response passes
    /// through (nothing below the sweep was measured). Apply it to a
    /// known response to compare it with a measured one.
    pub fn low_cut(&self, x: &mut [f32]) {
        crate::low_cut::apply(x, self.options.start_hz, f64::from(self.sample_rate));
    }

    pub(super) fn sweep(&self) -> &Sweep {
        &self.sweep
    }

    pub(super) fn sweep_samples(&self) -> Vec<f32> {
        self.sweep.samples(f64::from(self.sample_rate))
    }

    pub(super) fn sweep_frames(&self) -> usize {
        self.sweep_frames
    }

    pub(super) fn band(&self) -> Band {
        Band {
            low_hz: self.options.start_hz,
            high_hz: self.options.end_hz,
        }
    }
}
