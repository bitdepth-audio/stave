//! **Low cut** — the causal high-pass that band-limits a deconvolved
//! response at the bottom of the excited band.
//!
//! Below a sweep's start frequency nothing was measured, so the response
//! must be band-limited there. A zero-phase (symmetric) band limit would
//! ring *before* the onset for tens of milliseconds at very low level,
//! and cutting that ring off at the onset leaves an error falling only
//! as `1/f` — about −16 dB at 100 Hz for a 20 Hz edge. A causal filter
//! puts all its ringing after the onset, where the response keeps it, so
//! the trimmed response is exactly the device's response through this
//! filter: a second-order Butterworth high-pass an octave below the
//! band's low edge (RBJ cookbook, bilinear transform). [`apply`] runs the
//! same filter in time, to compare a known response or match a reference.

use core::f64::consts::{FRAC_1_SQRT_2, TAU};

use stave_dsp::primitives::spectral::Complex;

/// `(b0, b1, b2, a1, a2)` for a high-pass at `low_hz / 2`.
fn coefficients(low_hz: f64, sample_rate: f64) -> [f64; 5] {
    let w = TAU * (low_hz / 2.0) / sample_rate;
    let alpha = w.sin() / (2.0 * FRAC_1_SQRT_2);
    let cos = w.cos();
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos) / 2.0 / a0;
    [b0, -2.0 * b0, b0, -2.0 * cos / a0, (1.0 - alpha) / a0]
}

/// The filter's complex response at `f` Hz.
pub fn response(f: f64, low_hz: f64, sample_rate: f64) -> Complex<f64> {
    let [b0, b1, b2, a1, a2] = coefficients(low_hz, sample_rate);
    let w = TAU * f / sample_rate;
    let z1 = Complex::new(w.cos(), -w.sin());
    let z2 = z1 * z1;
    let one = Complex::new(1.0, 0.0);
    let num = one.scale(b0) + z1.scale(b1) + z2.scale(b2);
    let den = one + z1.scale(a1) + z2.scale(a2);
    // num / den
    let d = den.norm_sqr();
    let q = num * den.conj();
    Complex::new(q.re / d, q.im / d)
}

/// Run the filter over `x` in place.
pub fn apply(x: &mut [f32], low_hz: f64, sample_rate: f64) {
    let [b0, b1, b2, a1, a2] = coefficients(low_hz, sample_rate);
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for v in x.iter_mut() {
        let x0 = f64::from(*v);
        let y = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y;
        *v = y as f32;
    }
}
