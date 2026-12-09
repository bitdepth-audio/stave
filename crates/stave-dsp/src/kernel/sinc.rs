//! Windowed-sinc design: the ideal lowpass, the Kaiser window, and the
//! truncation and normalisation the half-bands and `Fir` are made by.
//! It sits in the kernel because the resamplers design their filters
//! with it; `primitives::spectral`
//! ([`Fir`](crate::primitives::spectral::Fir),
//! [`Window`](crate::primitives::spectral::window::Window)) is the same
//! code behind its public names.

use core::f64::consts::{PI, TAU};

/// The zeroth-order modified Bessel function of the first kind, by its
/// power series (summed until a term is below `1e-14` of the sum; fast
/// for the β of audio filters).
pub(crate) fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let half = 0.5 * x;
    let mut k = 1.0f64;
    loop {
        term *= (half / k) * (half / k);
        sum += term;
        if term < sum * 1e-14 {
            return sum;
        }
        k += 1.0;
    }
}

/// The Kaiser window of shape `beta` at offset `k` from the centre of a
/// window of half-width `m` (`k ∈ [−m, m]`; the centre weighs 1).
pub(crate) fn kaiser(beta: f64, k: f64, m: f64) -> f64 {
    let r = k / m;
    bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) * (1.0 / bessel_i0(beta))
}

/// Kaiser's estimate of the order (the length less one) of a filter
/// with `attenuation_db` of stopband across a transition `width` cycles
/// per sample wide (Oppenheim & Schafer §7.5.3).
pub(crate) fn kaiser_order(attenuation_db: f64, width: f64) -> f64 {
    (attenuation_db - 7.95) / (14.36 * width)
}

/// The ideal lowpass at `f` (cycles per sample) at offset `k` from the
/// centre, `sin(2π·f·k) / (π·k)`: `2·f` at the centre, and exactly zero
/// where `2·f·k` is a whole number (the sinc's zeros, which `sin` would
/// miss by an ulp).
pub(crate) fn ideal(f: f64, k: f64) -> f64 {
    if k == 0.0 {
        return 2.0 * f;
    }
    let turns = 2.0 * f * k;
    if turns == turns.round() {
        0.0
    } else {
        (TAU * f * k).sin() / (PI * k)
    }
}

/// The Blackman window at offset `k` from the centre of a window of
/// half-width `m` (`k ∈ [−m, m]`; the centre weighs 1):
/// `0.42 − 0.5·cos(2πx) + 0.08·cos(4πx)` at `x = (k + m)/(2m)`.
pub(crate) fn blackman(k: f64, m: f64) -> f64 {
    let x = (k + m) / (2.0 * m);
    0.42 - 0.5 * (TAU * x).cos() + 0.08 * (TAU * 2.0 * x).cos()
}

/// Fill `taps` (an even count, `2·half`) with the weights that read a
/// signal `frac` of the way from one sample to the next: the ideal
/// reconstruction `sinc(t)` at each tap's distance `t` from that point,
/// truncated by `weight(t, half)` and scaled to unity DC gain. Tap `j`
/// weighs the sample `j − (half − 1)` after the one the point follows.
pub(crate) fn fractional(taps: &mut [f64], frac: f64, weight: impl Fn(f64, f64) -> f64) {
    let half = (taps.len() / 2) as f64;
    for (j, tap) in taps.iter_mut().enumerate() {
        let t = (j as f64 - (half - 1.0)) - frac;
        *tap = ideal(0.5, t) * weight(t, half);
    }
    let sum: f64 = taps.iter().sum();
    for tap in taps {
        *tap /= sum;
    }
}

/// Fill `taps` with the true-peak interpolator of ITU-R BS.1770-4
/// annex 2 for the point `fraction` of the way from one sample to the
/// next: fractional windowed-sinc weights under a Blackman window,
/// `taps.len()/2` samples on each side of the point, oldest sample
/// first. The limiter (`effects::dynamics::Limiter`) and
/// `stave_measure`'s true-peak meter both reconstruct with it, so the
/// one holds what the other reads.
pub fn true_peak(taps: &mut [f64], fraction: f64) {
    fractional(taps, fraction, blackman);
}

/// Fill `taps` with the `ideal` response (a function of the offset from
/// the centre, `centre` its value there) truncated by `weight(k, m)`
/// (`m` the half-width, `(len − 1)/2`) and scaled to unity gain at
/// `reference` cycles per sample. Linear phase: symmetric taps.
pub(crate) fn windowed(
    taps: &mut [f64],
    centre: f64,
    ideal: impl Fn(f64) -> f64,
    weight: impl Fn(f64, f64) -> f64,
    reference: f64,
) {
    let len = taps.len();
    let m = (len - 1) as f64 / 2.0;
    let odd = len % 2 == 1;
    // The offsets ±k, ascending: 1, 2, … for an odd length; ½, 3⁄2, …
    // for an even one, which has no centre tap.
    let offset = |j: usize| if odd { (j + 1) as f64 } else { j as f64 + 0.5 };
    let centre = if odd { centre } else { 0.0 };
    let (lower, upper) = taps.split_at_mut(len / 2);
    let side = &mut upper[usize::from(odd)..];
    for (j, s) in side.iter_mut().enumerate() {
        let k = offset(j);
        *s = ideal(k) * weight(k, m);
    }
    let gain = if reference == 0.0 {
        centre + 2.0 * side.iter().sum::<f64>()
    } else {
        centre
            + 2.0
                * side
                    .iter()
                    .enumerate()
                    .map(|(j, &s)| s * (TAU * reference * offset(j)).cos())
                    .sum::<f64>()
    };
    let g = 1.0 / gain;
    for (j, s) in side.iter_mut().enumerate() {
        *s *= g;
        lower[len / 2 - 1 - j] = *s;
    }
    if odd {
        upper[0] = centre * g;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bessel_i0_matches_its_table_values() {
        // I0(1) and I0(5) to 16 digits (mpmath).
        assert!((bessel_i0(0.0) - 1.0).abs() < 1e-15);
        assert!((bessel_i0(1.0) - 1.266_065_877_752_008).abs() < 1e-13);
        assert!((bessel_i0(5.0) / 27.239_871_823_604_44 - 1.0).abs() < 1e-13);
    }
}
