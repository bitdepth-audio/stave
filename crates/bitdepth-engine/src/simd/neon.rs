//! NEON kernels (four lanes per vector, two vectors per iteration).

use super::scalar;
use core::arch::aarch64::*;

/// `dst[i] += src[i]`.
pub fn add(dst: &mut [f32], src: &[f32]) {
    let n = dst.len().min(src.len());
    let body = n - n % 8;
    let (d, s) = (dst.as_mut_ptr(), src.as_ptr());
    let mut i = 0;
    while i < body {
        // SAFETY: i + 8 <= body <= n and both slices hold at least n floats.
        unsafe {
            let a0 = vld1q_f32(d.add(i));
            let a1 = vld1q_f32(d.add(i + 4));
            let b0 = vld1q_f32(s.add(i));
            let b1 = vld1q_f32(s.add(i + 4));
            vst1q_f32(d.add(i), vaddq_f32(a0, b0));
            vst1q_f32(d.add(i + 4), vaddq_f32(a1, b1));
        }
        i += 8;
    }
    scalar::add(&mut dst[body..n], &src[body..n]);
}

/// `dst[i] += src[i] * gain` (unfused, to match the scalar path bit for bit).
pub fn gain_add(dst: &mut [f32], src: &[f32], gain: f32) {
    let n = dst.len().min(src.len());
    let body = n - n % 8;
    let (d, s) = (dst.as_mut_ptr(), src.as_ptr());
    let mut i = 0;
    while i < body {
        // SAFETY: i + 8 <= body <= n and both slices hold at least n floats.
        unsafe {
            let g = vdupq_n_f32(gain);
            let a0 = vld1q_f32(d.add(i));
            let a1 = vld1q_f32(d.add(i + 4));
            let b0 = vmulq_f32(vld1q_f32(s.add(i)), g);
            let b1 = vmulq_f32(vld1q_f32(s.add(i + 4)), g);
            vst1q_f32(d.add(i), vaddq_f32(a0, b0));
            vst1q_f32(d.add(i + 4), vaddq_f32(a1, b1));
        }
        i += 8;
    }
    scalar::gain_add(&mut dst[body..n], &src[body..n], gain);
}

/// `dst[i] = src[i] * gain`.
pub fn gain(dst: &mut [f32], src: &[f32], gain: f32) {
    let n = dst.len().min(src.len());
    let body = n - n % 8;
    let (d, s) = (dst.as_mut_ptr(), src.as_ptr());
    let mut i = 0;
    while i < body {
        // SAFETY: i + 8 <= body <= n and both slices hold at least n floats.
        unsafe {
            let g = vdupq_n_f32(gain);
            vst1q_f32(d.add(i), vmulq_f32(vld1q_f32(s.add(i)), g));
            vst1q_f32(d.add(i + 4), vmulq_f32(vld1q_f32(s.add(i + 4)), g));
        }
        i += 8;
    }
    scalar::gain(&mut dst[body..n], &src[body..n], gain);
}

/// Largest absolute value.
pub fn peak(src: &[f32]) -> f32 {
    let n = src.len();
    let body = n - n % 8;
    let s = src.as_ptr();
    let mut i = 0;
    // SAFETY: vdupq_n_f32 has no memory contract.
    let (mut m0, mut m1) = unsafe { (vdupq_n_f32(0.0), vdupq_n_f32(0.0)) };
    while i < body {
        // SAFETY: i + 8 <= body <= n = src.len().
        unsafe {
            m0 = vmaxq_f32(m0, vabsq_f32(vld1q_f32(s.add(i))));
            m1 = vmaxq_f32(m1, vabsq_f32(vld1q_f32(s.add(i + 4))));
        }
        i += 8;
    }
    // SAFETY: register-only reduction.
    let v = unsafe { vmaxvq_f32(vmaxq_f32(m0, m1)) };
    v.max(scalar::peak(&src[body..]))
}
