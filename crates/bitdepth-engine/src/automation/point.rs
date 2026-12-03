//! One automation breakpoint and the curve of the segment it starts.

/// Steepness of the curve warp at `curve = ±1`: the warp is
/// `expm1(k·t) / expm1(k)` with `k = curve · CURVE_STEEPNESS`.
pub const CURVE_STEEPNESS: f64 = 6.0;

/// A breakpoint: at `beat` the parameter is at `value`, and `curve` bends
/// the segment from here to the next point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Timeline position in beats.
    pub beat: f64,
    /// Normalized value, `0..=1`. The parameter maps it to its own range.
    pub value: f32,
    /// Bend of the segment to the next point, `-1..=1`; 0 is linear.
    /// See [`warp`].
    pub curve: f32,
}

impl Point {
    /// A point at `beat` with `value` and a linear segment after it.
    pub fn linear(beat: f64, value: f32) -> Self {
        Self {
            beat,
            value,
            curve: 0.0,
        }
    }

    /// A point at `beat` with `value` and a `curve`d segment after it.
    pub fn curved(beat: f64, value: f32, curve: f32) -> Self {
        Self { beat, value, curve }
    }
}

/// The curve warp: maps segment progress `t` in `0..=1` to eased
/// progress in `0..=1`.
///
/// `warp(t, c) = expm1(k·t) / expm1(k)` with `k = c · CURVE_STEEPNESS`,
/// and `warp(t, 0) = t`. It is monotonic, fixes 0 and 1, and is
/// point-symmetric between signs: `warp(t, -c) = 1 - warp(1 - t, c)`.
/// A positive curve starts slowly and finishes fast (the value hugs the
/// start point, then swings to the end); a negative curve moves fast
/// first and settles into the end point. At `c = ±1` the midpoint sits
/// at about 0.047 / 0.953 of the way.
#[inline]
pub fn warp(t: f64, curve: f32) -> f64 {
    Warp::new(curve).at(t)
}

/// [`warp`] with its per-segment constants computed once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Warp {
    k: f64,
    inv: f64,
}

impl Warp {
    /// Below this `|k|` the warp is linear to within f32 precision.
    const LINEAR: f64 = 1e-6;

    pub(crate) fn new(curve: f32) -> Self {
        let k = f64::from(curve) * CURVE_STEEPNESS;
        if k.abs() < Self::LINEAR {
            Self { k: 0.0, inv: 1.0 }
        } else {
            Self {
                k,
                inv: 1.0 / k.exp_m1(),
            }
        }
    }

    #[inline]
    pub(crate) fn at(self, t: f64) -> f64 {
        if self.k == 0.0 {
            t
        } else {
            (self.k * t).exp_m1() * self.inv
        }
    }
}
