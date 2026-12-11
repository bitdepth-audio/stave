//! x86_64: SSE2, in every x86_64 processor's baseline.

use core::arch::x86_64::{_mm_add_ps, _mm_loadu_ps, _mm_mul_ps, _mm_setzero_ps, _mm_storeu_ps};

/// [`crate::dot4`]: the four partials are the four lanes of one register.
#[inline]
pub(crate) fn dot4(x: &[f32], taps: &[f32]) -> f32 {
    let n = x.len().min(taps.len());
    let whole = n - n % 4;
    let mut parts = [0.0f32; 4];
    // SAFETY: SSE2 is part of the x86_64 baseline, so every intrinsic
    // here exists on the running processor. Each load reads the four
    // `f32` at `k .. k + 4` with `k + 4 <= whole <= n`, inside both
    // `x` and `taps`; the unaligned forms need no alignment. The store
    // writes four `f32` into `parts`, which holds four.
    unsafe {
        let mut acc = _mm_setzero_ps();
        let mut k = 0;
        while k < whole {
            let t = _mm_loadu_ps(taps.as_ptr().add(k));
            let v = _mm_loadu_ps(x.as_ptr().add(k));
            acc = _mm_add_ps(acc, _mm_mul_ps(t, v));
            k += 4;
        }
        _mm_storeu_ps(parts.as_mut_ptr(), acc);
    }
    crate::finish(parts, &x[whole..n], &taps[whole..n])
}
