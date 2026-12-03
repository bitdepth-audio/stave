//! **Tones** — the deterministic test material: exponential sweeps at
//! several levels (frequency response and harmonic distortion as drive
//! rises) and sine level ramps (where the device compresses and breaks
//! up, and whether it recovers the same way: the ramp comes back down).

use core::f64::consts::TAU;

use super::layout::{RAMP_GAP, RAMP_HZ, RAMP_SECONDS, SWEEP_GAP, SWEEP_LEVELS_DB, SWEEP_SECONDS};
use crate::level;
use crate::sweep::Sweep;

/// Sweeps, 20 Hz to 20 kHz (or 0.45 × the sample rate), one per level in
/// [`SWEEP_LEVELS_DB`], each followed by its gap.
pub fn sweeps(sample_rate: f64) -> Vec<f32> {
    let gap = (SWEEP_GAP * sample_rate) as usize;
    let mut out = Vec::new();
    for &db in &SWEEP_LEVELS_DB {
        let sweep = Sweep {
            start_hz: 20.0,
            end_hz: 20_000.0f64.min(0.45 * sample_rate),
            seconds: SWEEP_SECONDS,
            fade_in: 0.05,
            fade_out: 0.01,
            amplitude: level::amplitude(db),
        };
        out.extend(sweep.samples(sample_rate));
        out.resize(out.len() + gap, 0.0);
    }
    out
}

/// One ramp per tone in [`RAMP_HZ`]: −40 → 0 dB, then 0 → −40 dB, linear
/// in dB, each way [`RAMP_SECONDS`], then the gap. 10 ms fades at the
/// ends keep the −40 dB edges from clicking.
pub fn ramps(sample_rate: f64) -> Vec<f32> {
    let half = (RAMP_SECONDS * sample_rate) as usize;
    let gap = (RAMP_GAP * sample_rate) as usize;
    let edge = 0.01 * sample_rate;
    let mut out = Vec::new();
    for &hz in &RAMP_HZ {
        let n = 2 * half;
        for i in 0..n {
            let up = if i < half { i } else { n - i };
            let db = -40.0 + 40.0 * up as f64 / half as f64;
            let fade = (i as f64 / edge).min((n - i) as f64 / edge).min(1.0);
            let t = i as f64 / sample_rate;
            out.push((level::amplitude(db) * fade * (TAU * hz * t).sin()) as f32);
        }
        out.resize(out.len() + gap, 0.0);
    }
    out
}
