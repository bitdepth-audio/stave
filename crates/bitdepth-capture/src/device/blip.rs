//! **Blip** — the calibration chirp at the signal's start and end.
//!
//! A 40 ms exponential chirp, 200 Hz to 16 kHz (or 0.4 × the sample
//! rate, if lower), under a Hann window, peaking at −6 dB re the send
//! level. A chirp rather than a click: it carries far more energy at the
//! same peak (alignment survives a noisy return), and the mids it spends
//! most time in pass through any amp or cab. Deconvolving the return by
//! it gives the device's band-limited impulse response, whose peak is the
//! latency.

use crate::deconvolve::Band;
use crate::sweep::Sweep;

pub const SECONDS: f64 = 0.04;
pub const START_HZ: f64 = 200.0;
pub const END_HZ: f64 = 16_000.0;
pub const PEAK: f64 = 0.5;

fn end_hz(sample_rate: f64) -> f64 {
    END_HZ.min(0.4 * sample_rate)
}

/// The chirp's samples (relative to the send level).
pub fn samples(sample_rate: f64) -> Vec<f32> {
    let sweep = Sweep {
        start_hz: START_HZ,
        end_hz: end_hz(sample_rate),
        seconds: SECONDS,
        fade_in: 0.0,
        fade_out: 0.0,
        amplitude: PEAK,
    };
    let mut x = sweep.samples(sample_rate);
    let n = x.len() as f64;
    for (i, v) in x.iter_mut().enumerate() {
        let w = 0.5 - 0.5 * (core::f64::consts::TAU * (i as f64 + 0.5) / n).cos();
        *v = (f64::from(*v) * w) as f32;
    }
    x
}

/// The band the chirp excites.
pub fn band(sample_rate: f64) -> Band {
    Band {
        low_hz: START_HZ,
        high_hz: end_hz(sample_rate),
    }
}
