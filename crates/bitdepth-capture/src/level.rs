//! Levels: decibel conversions, power, and the error-to-signal ratio.

/// The lowest level reported, in dB: digital silence reads as this
/// rather than −∞ (which JSON cannot carry).
pub const FLOOR_DB: f64 = -200.0;

/// Amplitude for a level in dB.
pub fn amplitude(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A power (mean square) in dB, clamped to [`FLOOR_DB`].
pub fn power_db(power: f64) -> f64 {
    if power > 0.0 {
        (10.0 * power.log10()).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

/// The mean square of `x` (0 for an empty slice).
pub fn mean_square(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64
}

/// The absolute peak of `x`.
pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Scale `x` so its absolute peak is `target` (no change if silent).
pub fn normalise_peak(x: &mut [f32], target: f64) {
    let p = peak(x);
    if p > 0.0 {
        let g = (target / f64::from(p)) as f32;
        x.iter_mut().for_each(|v| *v *= g);
    }
}

/// The error-to-signal ratio `Σ(a − b)² / Σa²` over paired channels:
/// how far `b` is from the reference `a`, as a fraction of `a`'s energy
/// (0 is identical). An all-silent reference gives 0 when `b` is silent
/// too and infinity otherwise.
pub fn esr(a: &[&[f32]], b: &[&[f32]]) -> f64 {
    let (mut err, mut sig) = (0.0f64, 0.0f64);
    for (ca, cb) in a.iter().zip(b) {
        for (&x, &y) in ca.iter().zip(cb.iter()) {
            let (x, y) = (f64::from(x), f64::from(y));
            err += (x - y) * (x - y);
            sig += x * x;
        }
    }
    match (sig > 0.0, err > 0.0) {
        (true, _) => err / sig,
        (false, false) => 0.0,
        (false, true) => f64::INFINITY,
    }
}
