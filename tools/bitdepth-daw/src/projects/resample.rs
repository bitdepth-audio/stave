//! Sample-rate conversion for imported audio: band-limited (windowed
//! sinc) interpolation at any ratio. The kernel is a sinc with 64 zero
//! crossings each side under a Kaiser window (β = 10, about 100 dB
//! stopband), tabulated 512 times per zero crossing and read with linear
//! interpolation. Its cutoff sits at 95 % of the lower Nyquist frequency,
//! so downsampling does not alias; the passband is flat to about 20 kHz
//! at 44.1 and 48 kHz.

use std::sync::OnceLock;

/// Zero crossings each side of the kernel's centre.
const ZEROS: usize = 64;
/// Table entries per zero crossing.
const STEPS: usize = 512;
const BETA: f64 = 10.0;
/// The cutoff as a fraction of the lower Nyquist frequency.
const ROLLOFF: f64 = 0.95;

/// The kernel's right half, from its centre to its last zero crossing.
fn table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let n = ZEROS * STEPS;
        (0..=n + 1)
            .map(|i| {
                let u = i as f64 / STEPS as f64;
                if u >= ZEROS as f64 {
                    return 0.0;
                }
                let x = std::f64::consts::PI * u;
                let sinc = if i == 0 { 1.0 } else { x.sin() / x };
                let w = u / ZEROS as f64;
                (sinc * bessel_i0(BETA * (1.0 - w * w).sqrt()) / bessel_i0(BETA)) as f32
            })
            .collect()
    })
}

/// The kernel `u` zero crossings from its centre.
fn kernel(table: &[f32], u: f64) -> f32 {
    let pos = u.abs() * STEPS as f64;
    let i = pos as usize;
    if i >= ZEROS * STEPS {
        return 0.0;
    }
    let frac = (pos - i as f64) as f32;
    table[i] + (table[i + 1] - table[i]) * frac
}

/// The modified Bessel function of the first kind, order zero (its series).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    let q = x * x / 4.0;
    for k in 1..64 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// The length of `frames` at `from` Hz once converted to `to` Hz.
pub fn length(frames: usize, from: u32, to: u32) -> usize {
    (frames as u128 * u128::from(to)).div_ceil(u128::from(from.max(1))) as usize
}

/// `x`, sampled at `from` Hz, converted to `to` Hz.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 || to == 0 {
        return x.to_vec();
    }
    let table = table();
    let step = f64::from(from) / f64::from(to);
    // The cutoff, in cycles per input sample (relative to its Nyquist).
    let fc = (f64::from(to) / f64::from(from)).min(1.0) * ROLLOFF;
    let half = ZEROS as f64 / fc;
    let n = x.len() as i64;
    (0..length(x.len(), from, to))
        .map(|j| {
            let t = j as f64 * step;
            let (a, b) = (
                ((t - half).ceil() as i64).max(0),
                ((t + half).floor() as i64).min(n - 1),
            );
            let mut acc = 0.0f32;
            for k in a..=b {
                acc += x[k as usize] * kernel(table, (t - k as f64) * fc);
            }
            acc * fc as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    #[test]
    fn a_second_at_44_1_khz_becomes_a_second_at_48_khz() {
        assert_eq!(length(44_100, 44_100, 48_000), 48_000);
        assert_eq!(resample(&vec![0.0; 44_100], 44_100, 48_000).len(), 48_000);
        assert_eq!(resample(&vec![0.0; 48_000], 48_000, 44_100).len(), 44_100);
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level() {
        // 1 kHz at 44.1 kHz resampled to 48 kHz matches 1 kHz generated at 48 kHz (away from the edges).
        let out = resample(&sine(1000.0, 44_100, 4410), 44_100, 48_000);
        let want = sine(1000.0, 48_000, out.len());
        let worst = (500..out.len() - 500)
            .map(|i| (out[i] - want[i]).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-3, "worst error {worst}");
    }

    #[test]
    fn downsampling_removes_what_the_new_rate_cannot_hold() {
        // 23 kHz at 48 kHz has no place at 44.1 kHz (Nyquist 22.05 kHz): it must not alias back.
        let out = resample(&sine(23_000.0, 48_000, 9600), 48_000, 44_100);
        let rms = (out[1000..out.len() - 1000]
            .iter()
            .map(|x| x * x)
            .sum::<f32>()
            / (out.len() - 2000) as f32)
            .sqrt();
        assert!(rms < 1e-3, "aliased energy {rms}");
    }

    /// The table's window is stave-dsp's Kaiser window, bit for bit: the
    /// two Bessel series stop at different terms (1e-17 here, 1e-14
    /// there), which no f32 entry sees.
    #[test]
    fn the_kernel_is_a_sinc_under_stave_dsps_kaiser_window() {
        let n = ZEROS * STEPS;
        let window = stave_dsp::primitives::spectral::Window::Kaiser { beta: BETA };
        let window = window.symmetric(2 * n + 1);
        let table = table();
        for i in 0..n {
            let x = std::f64::consts::PI * i as f64 / STEPS as f64;
            let sinc = if i == 0 { 1.0 } else { x.sin() / x };
            let shared = (sinc * window[n + i]) as f32;
            assert_eq!(shared.to_bits(), table[i].to_bits(), "entry {i}");
        }
        assert_eq!(table[n..], [0.0, 0.0]);
    }
}
