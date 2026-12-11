//! stave-simd — the kernels whose best code differs by processor, each
//! as one portable reference and one hand-written form per target, behind
//! one safe function (PERF.md, "Per-platform adapters").
//!
//! A kernel lives here only when measurement shows the compiler's own
//! vectorisation of safe code leaves a large, named gain: `stave-dsp`
//! forbids `unsafe`, and the intrinsics need it. Each kernel states its
//! arithmetic exactly (which products are added in which order), so every
//! form is bit-identical to [`portable`]; the tests hold every form to it
//! over lengths 0 to 67 at odd offsets.
//!
//! The form is chosen once, at build time, from what every processor of
//! the target has: SSE2 on x86_64 and NEON on aarch64 are in the target's
//! baseline, so no detection runs and no call pays for a choice. The
//! `portable` feature (and Miri, which interprets the reference) takes
//! the portable form everywhere.
//!
//! | kernel | portable | x86_64 | aarch64 | user | measured |
//! |---|---|---|---|---|---|
//! | [`dot4`] | scalar, four partials | SSE2 | NEON | the limiter's true-peak detector | see `dot4` |
//! | [`Native`] (an FFT) | `stave_dsp`'s `Fft` | — | Accelerate's vDSP DFT, macOS 12+, `f32` (looked up at run time) | the convolver's and the STFT's `_with` transforms | M1: real 4096 15.6 → 5.3 cycles a point, convolver-1k 43.6 → 26.2 a sample |
//!
//! And one run-time choice, for kernels written in safe code that gain
//! from a wider instruction set than the target's baseline: [`Level`],
//! found once, runs a [`Body`] compiled for x86-64-v3 (AVX2, FMA) where
//! the processor has it.

#[cfg(all(target_os = "macos", not(feature = "portable"), not(miri)))]
mod accelerate;
mod complex;
mod level;
pub mod portable;

pub use complex::{Complex, FftFloat, Native, Unavailable};
pub use level::{Body, Level};

#[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
mod x86;
#[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
use x86 as target;

#[cfg(all(target_arch = "aarch64", not(feature = "portable"), not(miri)))]
mod neon;
#[cfg(all(target_arch = "aarch64", not(feature = "portable"), not(miri)))]
use neon as target;

#[cfg(not(all(
    any(target_arch = "x86_64", target_arch = "aarch64"),
    not(feature = "portable"),
    not(miri)
)))]
use portable as target;

/// `Σ taps[k]·x[k]` over the shorter slice's length, added in four
/// partial sums: product `k` into partial `k mod 4`, each partial in
/// order of `k`, then `(p0 + p1) + (p2 + p3)`. Every form gives
/// [`portable::dot4`]'s value to the bit.
///
/// One sum in order of `k` is a chain of adds as long as the slices;
/// four partials are four chains a quarter as long, one vector wide.
/// Written in safe code, the compiler packed the partials of the
/// limiter's detector differently per target: on x86_64 (SSE2) into
/// pairs of scalar loads and shuffles, 1557 instructions a stereo
/// frame of `main-limiter` against 923 for the sum in order (see
/// `stave-dsp`'s limiter for the timings).
#[inline]
pub fn dot4(x: &[f32], taps: &[f32]) -> f32 {
    target::dot4(x, taps)
}

/// The partials after the whole fours: the products of the last
/// `len mod 4` terms added into their partials, then the pairwise sum.
#[inline(always)]
fn finish(mut parts: [f32; 4], x: &[f32], taps: &[f32]) -> f32 {
    for (k, (x, tap)) in x.iter().zip(taps).enumerate() {
        parts[k] += tap * x;
    }
    (parts[0] + parts[1]) + (parts[2] + parts[3])
}

#[cfg(test)]
mod tests;
