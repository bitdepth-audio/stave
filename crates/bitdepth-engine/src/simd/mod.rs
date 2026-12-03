//! Engine buffer kernels: add, gain, gain-add and peak.
//!
//! On aarch64 these are NEON (`core::arch::aarch64`); elsewhere the scalar
//! versions. Both produce bit-identical results: gain-add is an unfused
//! multiply then add in both, and peak is an exact max.

pub mod scalar;

#[cfg(target_arch = "aarch64")]
pub mod neon;

#[cfg(target_arch = "aarch64")]
use neon as imp;
#[cfg(not(target_arch = "aarch64"))]
use scalar as imp;

/// `dst[i] += src[i]` over the shorter length.
#[inline]
pub fn add(dst: &mut [f32], src: &[f32]) {
    imp::add(dst, src)
}

/// `dst[i] += src[i] * gain` over the shorter length.
#[inline]
pub fn gain_add(dst: &mut [f32], src: &[f32], gain: f32) {
    imp::gain_add(dst, src, gain)
}

/// `dst[i] = src[i] * gain` over the shorter length.
#[inline]
pub fn gain(dst: &mut [f32], src: &[f32], gain: f32) {
    imp::gain(dst, src, gain)
}

/// Largest absolute sample value, `0.0` for an empty slice.
#[inline]
pub fn peak(src: &[f32]) -> f32 {
    imp::peak(src)
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests;
