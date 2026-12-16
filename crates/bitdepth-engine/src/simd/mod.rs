//! Engine buffer kernels: add, gain and peak.
//!
//! Plain loops the compiler vectorises. Hand-written NEON was measured
//! against them on an M1 at 16 to 1,024 frames and was no faster for any
//! of the three (peak: 63 ns against 41 at 1,024 frames), so there is one
//! implementation, the same on every target.

/// `dst[i] += src[i]` over the shorter length.
#[inline]
pub fn add(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += *s;
    }
}

/// `dst[i] = src[i] * gain` over the shorter length.
#[inline]
pub fn gain(dst: &mut [f32], src: &[f32], gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d = *s * gain;
    }
}

/// Largest sample magnitude, `0.0` for an empty slice: infinite if a
/// sample is, and NaN if one is NaN. A peak of exactly `0.0` therefore
/// means every sample is zero, which is what the engine's silence flag
/// reads from it; a buffer holding a NaN is never silent.
///
/// Magnitudes are compared as bit patterns with the sign cleared, where
/// integer order is float order with the infinity above every finite
/// value and NaN above the infinity. An integer maximum has no order of
/// evaluation to keep, so the loop vectorises.
#[inline]
pub fn peak(src: &[f32]) -> f32 {
    const MAGNITUDE: u32 = 0x7fff_ffff;
    f32::from_bits(src.iter().fold(0, |m, x| m.max(x.to_bits() & MAGNITUDE)))
}

#[cfg(test)]
mod tests;
