//! **Harmonics** — the distortion responses an exponential sweep
//! separates in time: order `m` lands `T·ln m / ln(f₂/f₁)` before the
//! linear response. Each is measured over the linear response's length
//! (or the gap to the next order, if shorter) and reported as energy
//! relative to the linear response, dB.

use super::trim::Cut;
use super::Plan;
use crate::deconvolve::at;
use crate::level;

/// The orders reported: 2 through 5.
pub const ORDERS: [u32; 4] = [2, 3, 4, 5];

/// The level of each order in [`ORDERS`], dB re the linear response, for
/// the pass whose window starts at lag `window_start` of the
/// deconvolutions (`cut` is in that window's frames).
pub fn levels(plan: &Plan, deconvolved: &[Vec<f64>], window_start: i64, cut: &Cut) -> [f64; 4] {
    let sr = f64::from(plan.sample_rate());
    let offset = |m: u32| (plan.sweep().harmonic_offset(m) * sr).round() as i64;
    let len = (cut.end - cut.start) as i64;
    let energy = |from: i64, n: i64| -> f64 {
        deconvolved
            .iter()
            .map(|d| (from..from + n).map(|t| at(d, t).powi(2)).sum::<f64>())
            .sum()
    };
    let linear = energy(window_start + cut.start as i64, len);
    let mut out = [0.0; 4];
    for (o, &m) in out.iter_mut().zip(&ORDERS) {
        let gap = offset(m) - if m == 2 { 0 } else { offset(m - 1) };
        let from = window_start + cut.start as i64 - offset(m);
        let h = energy(from, len.min(gap));
        *o = level::power_db(h) - level::power_db(linear);
    }
    out
}
