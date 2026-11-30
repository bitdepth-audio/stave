//! **Deconvolution** by regularised spectral division.
//!
//! The impulse response is `h = IFFT(Y·X̄·W / (|X|² + ε))`: the recording's
//! spectrum `Y` divided by the reference's `X`, exactly where the
//! reference has energy. Chosen over Farina's analytic inverse (the
//! time-reversed sweep with a +6 dB/octave tilt) because division is
//! exact for whatever was actually sent — fades, band edges and the
//! sweep's ripple included — where the analytic inverse leaves their
//! error in the result. Two guards keep it well conditioned:
//!
//! * `ε` is a given fraction of the reference's peak power in the band
//!   ([`EXACT`], −90 dB, for a sweep: in band `|X|²` is far above it and
//!   the division is exact to 0.01 %);
//! * `W` is the band limit. At the top it is zero-phase and *inside* the
//!   excited band: 1 up to `high/`[`HIGH_SKIRT`], a raised cosine to 0 at
//!   `high`, 0 above (a sweep's top edge holds little energy and its
//!   harmonics land above it), a smooth skirt so the band-limited pulse
//!   rings for only a few frames before its peak. At the bottom it is
//!   the causal [`low_cut`](crate::low_cut) (zero-phase there would ring
//!   for tens of milliseconds before the onset), with a zero-phase
//!   raised cosine from `low/8` to `low/4`, where the low cut is already
//!   12–24 dB down, so bins nearly empty of excitation never amplify
//!   noise. From `low` to `high/`[`HIGH_SKIRT`] — the flat band,
//!   [`Band::flat`] — the response is exact up to the low cut.
//!
//! The transform is linear (circular) of a power-of-two length at least
//! `recording + reference`, so the causal lags `0..recording` never
//! alias the anti-causal ones, which wrap to the end of the buffer (read
//! them with [`at`]). Computed in `f64`.

use stave_dsp::primitives::spectral::Complex;
use stave_dsp::Fft;

use crate::low_cut;

/// ε for an exact inverse of a sweep, relative to its in-band peak
/// power (−90 dB).
pub const EXACT: f64 = 1e-9;

/// The high skirt's width: down from `high` by this ratio.
pub const HIGH_SKIRT: f64 = 1.15;

/// The frequencies the reference excites, Hz.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Band {
    pub low_hz: f64,
    pub high_hz: f64,
}

impl Band {
    /// Where the response is exact up to the low cut, Hz.
    pub fn flat(&self) -> (f64, f64) {
        (self.low_hz, self.high_hz / HIGH_SKIRT)
    }
}

/// A planned inverse of one reference signal, for recordings up to a
/// given length.
pub struct Inverse {
    fft: Fft<f64>,
    /// `X̄·W / ((|X|² + ε)·n)`: the `1/n` of the inverse folded in.
    filter: Vec<Complex<f64>>,
}

impl Inverse {
    /// Plan the inverse of `reference` for recordings of up to
    /// `max_recording` frames, with ε = `regularisation` × the
    /// reference's in-band peak power.
    pub fn new(
        reference: &[f32],
        max_recording: usize,
        band: Band,
        regularisation: f64,
        sample_rate: f64,
    ) -> Self {
        let n = (max_recording + reference.len()).next_power_of_two().max(2);
        let fft = Fft::<f64>::new(n);
        let spectrum = real_spectrum(&fft, reference);
        let bin_hz = sample_rate / n as f64;
        let window: Vec<f64> = (0..spectrum.len())
            .map(|k| band_window(k as f64 * bin_hz, band, sample_rate / 2.0))
            .collect();
        let peak = spectrum
            .iter()
            .zip(&window)
            .filter(|(_, &w)| w >= 1.0)
            .map(|(x, _)| x.norm_sqr())
            .fold(0.0f64, f64::max);
        let eps = (regularisation * peak).max(f64::MIN_POSITIVE);
        let filter = spectrum
            .iter()
            .zip(&window)
            .enumerate()
            .map(|(k, (x, &w))| {
                let cut = low_cut::response(k as f64 * bin_hz, band.low_hz, sample_rate);
                x.conj().scale(w / ((x.norm_sqr() + eps) * n as f64)) * cut
            })
            .collect();
        Self { fft, filter }
    }

    /// The transform length: the deconvolution's length.
    pub fn len(&self) -> usize {
        self.fft.len()
    }

    /// The deconvolution of `recording` (at most the planned length):
    /// lag `t ≥ 0` at index `t`, lag `−t` at `len − t`.
    pub fn apply(&self, recording: &[f32]) -> Vec<f64> {
        assert!(
            recording.len() <= self.len(),
            "Inverse::apply: recording longer than planned"
        );
        let mut y = real_spectrum(&self.fft, recording);
        for (v, f) in y.iter_mut().zip(&self.filter) {
            *v = *v * *f;
        }
        let mut out = vec![0.0f64; self.len()];
        self.fft.inverse_real(&mut y, &mut out);
        out
    }
}

/// The band-limited pulse: the response of an ideal impulse through the
/// band window, lags `0..n/2` (it is zero-phase, so lag `−k` equals lag
/// `k`), peak 1.
fn pulse(band: Band, sample_rate: f64) -> Vec<f64> {
    let n = 1 << 15;
    let fft = Fft::<f64>::new(n);
    let bin_hz = sample_rate / n as f64;
    let mut spectrum: Vec<Complex<f64>> = (0..fft.real_bins())
        .map(|k| Complex::new(band_window(k as f64 * bin_hz, band, sample_rate / 2.0), 0.0))
        .collect();
    let mut p = vec![0.0f64; n];
    fft.inverse_real(&mut spectrum, &mut p);
    let peak = p[0];
    p.truncate(n / 2);
    p.iter_mut().for_each(|v| *v /= peak);
    p
}

/// How far before its peak the band-limited pulse rings above
/// [`PRECURSOR_DB`]: the pre-roll a response needs so that cutting it at
/// the onset does not cut the pulse (and spread that cut's error across
/// the band).
pub fn pulse_precursor(band: Band, sample_rate: f64) -> usize {
    let threshold = 10f64.powf(PRECURSOR_DB / 20.0);
    pulse(band, sample_rate)
        .iter()
        .rposition(|v| v.abs() >= threshold)
        .unwrap_or(0)
}

/// The pulse's ringing below this level, re its peak, may be cut.
pub const PRECURSOR_DB: f64 = -50.0;

/// The value at signed lag `lag` of a deconvolution (negative lags wrap).
pub fn at(d: &[f64], lag: i64) -> f64 {
    d[lag.rem_euclid(d.len() as i64) as usize]
}

fn real_spectrum(fft: &Fft<f64>, x: &[f32]) -> Vec<Complex<f64>> {
    let mut padded = vec![0.0f64; fft.len()];
    for (p, &v) in padded.iter_mut().zip(x) {
        *p = f64::from(v);
    }
    let mut spectrum = vec![Complex::default(); fft.real_bins()];
    fft.forward_real(&padded, &mut spectrum);
    spectrum
}

/// `W(f)`, the zero-phase part of the band limit: a raised cosine up
/// from 0 at `low/8` to 1 at `low/4`, 1 to `high/HIGH_SKIRT`, a raised
/// cosine down to 0 at `high`, 0 above.
fn band_window(f: f64, band: Band, nyquist: f64) -> f64 {
    let cos_ramp = |x: f64| 0.5 - 0.5 * (core::f64::consts::PI * x.clamp(0.0, 1.0)).cos();
    let (floor_lo, floor_hi) = (band.low_hz / 8.0, band.low_hz / 4.0);
    let hi = band.high_hz / HIGH_SKIRT;
    let high = band.high_hz.min(nyquist);
    if f <= floor_lo || f >= high {
        0.0
    } else if f < floor_hi {
        cos_ramp((f - floor_lo) / (floor_hi - floor_lo))
    } else if f <= hi {
        1.0
    } else {
        cos_ramp((high - f) / (high - hi))
    }
}

#[cfg(test)]
mod tests {
    use super::{Band, Inverse};

    #[test]
    fn recovers_a_delayed_scaled_impulse() {
        let sr = 48_000.0;
        let reference: Vec<f32> = (0..4096)
            .map(|i| ((i * 7919) % 1000) as f32 / 500.0 - 1.0)
            .collect();
        let mut recording = vec![0.0f32; 8192];
        for (i, &v) in reference.iter().enumerate() {
            recording[i + 100] += 0.5 * v;
        }
        let band = Band {
            low_hz: 10.0,
            high_hz: sr / 2.0,
        };
        let inv = Inverse::new(&reference, recording.len(), band, super::EXACT, sr);
        let d = inv.apply(&recording);
        let (i, _, v) =
            crate::peak::locate(&d.iter().map(|x| x.abs()).collect::<Vec<_>>()).unwrap();
        assert_eq!(i, 100);
        // The window's top skirt reaches Nyquist, so a little of the
        // broadband pulse's energy is outside the band.
        assert!((d[100] - 0.5).abs() < 0.1, "gain {v}");
    }
}
