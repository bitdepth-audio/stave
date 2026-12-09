//! aarch64: NEON, in every aarch64 processor's baseline.

use core::arch::aarch64::{vaddq_f32, vdupq_n_f32, vld1q_f32, vmulq_f32, vst1q_f32};

/// [`crate::dot4`]: the four partials are the four lanes of one register.
/// A multiply then an add, never `vfmaq` (fused: another rounding).
#[inline]
pub(crate) fn dot4(x: &[f32], taps: &[f32]) -> f32 {
    let n = x.len().min(taps.len());
    let whole = n - n % 4;
    let mut parts = [0.0f32; 4];
    // SAFETY: NEON is part of the aarch64 baseline, so every intrinsic
    // here exists on the running processor. Each load reads the four
    // `f32` at `k .. k + 4` with `k + 4 <= whole <= n`, inside both
    // `x` and `taps` (`vld1q_f32` needs only `f32` alignment). The store
    // writes four `f32` into `parts`, which holds four.
    unsafe {
        let mut acc = vdupq_n_f32(0.0);
        let mut k = 0;
        while k < whole {
            let t = vld1q_f32(taps.as_ptr().add(k));
            let v = vld1q_f32(x.as_ptr().add(k));
            acc = vaddq_f32(acc, vmulq_f32(t, v));
            k += 4;
        }
        vst1q_f32(parts.as_mut_ptr(), acc);
    }
    crate::finish(parts, &x[whole..n], &taps[whole..n])
}
