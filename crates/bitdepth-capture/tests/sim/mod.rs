//! Simulated hardware for the tests: known linear and nonlinear systems,
//! latency, noise and clock drift — no real I/O.
#![allow(dead_code)]

use stave_dsp::primitives::spectral::Complex;
use stave_dsp::Fft;

/// `x` delayed by `frames` (zeros in front), then cut or padded to `len`.
pub fn delay(x: &[f32], frames: usize, len: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    out.extend_from_slice(x);
    out.resize(len, 0.0);
    out
}

/// Linear convolution of `x` with `h` (by FFT), `x.len() + h.len() − 1`
/// long.
pub fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let len = x.len() + h.len() - 1;
    let n = len.next_power_of_two();
    let fft = Fft::<f64>::new(n);
    let spec = |v: &[f32]| {
        let mut p = vec![0.0f64; n];
        p.iter_mut().zip(v).for_each(|(a, &b)| *a = f64::from(b));
        let mut s = vec![Complex::default(); fft.real_bins()];
        fft.forward_real(&p, &mut s);
        s
    };
    let (sx, sh) = (spec(x), spec(h));
    let mut prod: Vec<Complex<f64>> = sx.iter().zip(&sh).map(|(a, b)| *a * *b).collect();
    let mut out = vec![0.0f64; n];
    fft.inverse_real(&mut prod, &mut out);
    out[..len].iter().map(|v| (v / n as f64) as f32).collect()
}

/// `x` with seeded white noise at `db` RMS added.
pub fn add_noise(x: &mut [f32], db: f64, seed: u64) {
    let amp = 10f64.powf(db / 20.0);
    let mut s = seed;
    for v in x.iter_mut() {
        // Sum of four uniforms, scaled to unit variance.
        let mut g = 0.0;
        for _ in 0..4 {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            g += (s >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0;
        }
        *v += (amp * g * (3.0f64 / 4.0).sqrt()) as f32;
    }
}

/// `tanh(drive·x)/drive`: unity small-signal gain, soft saturation.
pub fn soft_clip(x: &[f32], drive: f32) -> Vec<f32> {
    x.iter().map(|&v| (drive * v).tanh() / drive).collect()
}

/// Mild distortion that does not alias, as an analog stage would not:
/// `x + (tanh(k·xₗ)/k − xₗ)` where `xₗ` is `x` brick-wall low-passed at
/// a sixth of the sample rate, so every harmonic up to the 3rd stays
/// below Nyquist. (A plain `tanh` at the sample rate folds the sweep's
/// upper harmonics back into the band, where no capture of real
/// hardware would see them.) Its linear part is exactly unity.
pub fn soft_clip_band_limited(x: &[f32], drive: f32, sample_rate: f64) -> Vec<f32> {
    let low = brickwall(x, sample_rate / 6.0, sample_rate);
    x.iter()
        .zip(&low)
        .map(|(&v, &l)| v + ((drive * l).tanh() / drive - l))
        .collect()
}

/// `x` with every bin above `hz` removed (one FFT over the whole signal).
pub fn brickwall(x: &[f32], hz: f64, sample_rate: f64) -> Vec<f32> {
    let n = (2 * x.len()).next_power_of_two();
    let fft = Fft::<f64>::new(n);
    let mut p = vec![0.0f64; n];
    p.iter_mut().zip(x).for_each(|(a, &b)| *a = f64::from(b));
    let mut s = vec![Complex::default(); fft.real_bins()];
    fft.forward_real(&p, &mut s);
    let cut = (hz / sample_rate * n as f64) as usize;
    s.iter_mut().skip(cut).for_each(|v| *v = Complex::default());
    fft.inverse_real(&mut s, &mut p);
    p[..x.len()].iter().map(|v| (v / n as f64) as f32).collect()
}

/// A one-pole low-pass at `hz`.
pub fn one_pole(x: &[f32], hz: f64, sample_rate: f64) -> Vec<f32> {
    let a = (-core::f64::consts::TAU * hz / sample_rate).exp();
    let mut y = 0.0f64;
    x.iter()
        .map(|&v| {
            y = (1.0 - a) * f64::from(v) + a * y;
            y as f32
        })
        .collect()
}

/// `x` read on a clock running `ppm` fast: output frame `n` is `x` at
/// `n·(1 + ppm·10⁻⁶)`, linearly interpolated.
pub fn drift(x: &[f32], ppm: f64) -> Vec<f32> {
    let r = 1.0 + ppm * 1e-6;
    (0..x.len())
        .map(|n| {
            let t = n as f64 * r;
            let i = t.floor() as usize;
            let f = (t - i as f64) as f32;
            match (x.get(i), x.get(i + 1)) {
                (Some(&a), Some(&b)) => a + f * (b - a),
                (Some(&a), None) => a,
                _ => 0.0,
            }
        })
        .collect()
}

/// A synthetic guitar-cab IR: the direct tap (the largest) and a few
/// decaying cone resonances, 1024 taps, scaled as a mic'd cab returns
/// (its resonances never push the −12 dBFS sweep past full scale).
pub fn cab_ir(sample_rate: f64) -> Vec<f32> {
    let modes = [
        (110.0, 0.25, 60.0),
        (1_800.0, 0.35, 25.0),
        (3_200.0, 0.3, 12.0),
        (5_500.0, 0.15, 6.0),
    ];
    (0..1024)
        .map(|n| {
            let t = n as f64;
            let body: f64 = modes
                .iter()
                .map(|&(hz, g, tau)| {
                    g * (-t / tau).exp() * (core::f64::consts::TAU * hz * t / sample_rate).sin()
                })
                .sum();
            (0.25 * (if n == 0 { 1.0 } else { 0.0 } + body * 0.8)) as f32
        })
        .collect()
}

/// A decaying-noise reverb: a direct tap, then seeded noise decaying
/// with `t60` seconds, `seconds` long.
pub fn reverb_ir(sample_rate: f64, t60: f64, seconds: f64) -> Vec<f32> {
    let n = (seconds * sample_rate) as usize;
    let mut tail = vec![0.0f32; n];
    add_noise(&mut tail, -12.0, 0xEE);
    tail[0] = 1.0;
    for (i, v) in tail.iter_mut().enumerate().skip(1) {
        let t = i as f64 / sample_rate;
        *v *= (10f64.powf(-3.0 * t / t60) * (t / 0.005).min(1.0)) as f32;
    }
    tail
}

/// Energy of the difference over the energy of `reference`, dB, over the
/// bins in `[lo, hi]` Hz (both zero-padded to one FFT length).
pub fn spectral_error_db(
    got: &[f32],
    reference: &[f32],
    lo: f64,
    hi: f64,
    sample_rate: f64,
) -> f64 {
    let n = got.len().max(reference.len()).next_power_of_two() * 2;
    let fft = Fft::<f64>::new(n);
    let spec = |v: &[f32]| {
        let mut p = vec![0.0f64; n];
        p.iter_mut().zip(v).for_each(|(a, &b)| *a = f64::from(b));
        let mut s = vec![Complex::default(); fft.real_bins()];
        fft.forward_real(&p, &mut s);
        s
    };
    let (g, r) = (spec(got), spec(reference));
    let (mut err, mut sig) = (0.0, 0.0);
    for k in 0..g.len() {
        let f = k as f64 * sample_rate / n as f64;
        if f >= lo && f <= hi {
            err += (g[k] - r[k]).norm_sqr();
            sig += r[k].norm_sqr();
        }
    }
    10.0 * (err / sig).log10()
}
