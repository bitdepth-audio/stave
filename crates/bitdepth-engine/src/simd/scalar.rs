//! Scalar reference kernels; the fallback off aarch64 and the NEON tails.

/// `dst[i] += src[i]`.
pub fn add(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += *s;
    }
}

/// `dst[i] += src[i] * gain` (multiply, then add; not fused).
pub fn gain_add(dst: &mut [f32], src: &[f32], gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += *s * gain;
    }
}

/// `dst[i] = src[i] * gain`.
pub fn gain(dst: &mut [f32], src: &[f32], gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d = *s * gain;
    }
}

/// Largest absolute value.
pub fn peak(src: &[f32]) -> f32 {
    src.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}
