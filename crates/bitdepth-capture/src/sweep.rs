//! **Exponential sine sweep** (Farina, "Simultaneous measurement of
//! impulse response and distortion with a swept-sine technique", AES
//! 2000): frequency rises exponentially from `start` to `end` Hz over the
//! duration, so each octave gets equal time and the spectrum falls
//! 3 dB/octave (pink).
//!
//! `x(t) = sin(2π·f₁·T/ln(f₂/f₁)·(e^{t·ln(f₂/f₁)/T} − 1))`
//!
//! Its useful property: harmonic distortion of order `m` lands, after
//! deconvolution, [`Sweep::harmonic_offset`] seconds *before* the linear
//! impulse response, so the two separate by time windowing.

use core::f64::consts::TAU;

/// One sweep's shape.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Sweep {
    pub start_hz: f64,
    pub end_hz: f64,
    pub seconds: f64,
    /// Raised-cosine fade at the start (low end), seconds.
    pub fade_in: f64,
    /// Raised-cosine fade at the end (high end), seconds.
    pub fade_out: f64,
    /// Peak amplitude (linear).
    pub amplitude: f64,
}

impl Sweep {
    /// Frames at `sample_rate`.
    pub fn frames(&self, sample_rate: f64) -> usize {
        (self.seconds * sample_rate).round() as usize
    }

    /// The sweep's samples at `sample_rate`.
    pub fn samples(&self, sample_rate: f64) -> Vec<f32> {
        let n = self.frames(sample_rate);
        let ratio = (self.end_hz / self.start_hz).ln();
        let k = self.start_hz * self.seconds / ratio;
        let fade_in = (self.fade_in * sample_rate).max(1.0);
        let fade_out = (self.fade_out * sample_rate).max(1.0);
        (0..n)
            .map(|i| {
                let t = i as f64 / sample_rate;
                let phase = TAU * k * ((t * ratio / self.seconds).exp() - 1.0);
                let from_end = (n - i) as f64;
                let env = ramp(i as f64 / fade_in) * ramp(from_end / fade_out);
                (self.amplitude * env * phase.sin()) as f32
            })
            .collect()
    }

    /// Seconds before the linear response at which the order-`m`
    /// harmonic response appears: `T·ln(m)/ln(f₂/f₁)`.
    pub fn harmonic_offset(&self, m: u32) -> f64 {
        self.seconds * f64::from(m).ln() / (self.end_hz / self.start_hz).ln()
    }
}

/// A raised-cosine ramp: 0 at `x ≤ 0`, 1 at `x ≥ 1`.
fn ramp(x: f64) -> f64 {
    if x >= 1.0 {
        1.0
    } else if x <= 0.0 {
        0.0
    } else {
        0.5 - 0.5 * (core::f64::consts::PI * x).cos()
    }
}
