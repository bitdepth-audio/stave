//! The complex scalar and the transform scalars the FFT runs in, and the
//! seam a platform transform plugs into ([`Native`]). They live here,
//! beside the platform code that implements that seam for them;
//! `stave-dsp` re-exports them where they always were
//! (`stave_dsp::primitives::spectral`).

use core::fmt::Debug;
use core::ops::{Add, Mul, Neg, Sub};

mod sealed {
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for f64 {}
}

/// The scalar `stave_dsp`'s `Fft` runs in: `f32` or `f64` (sealed).
pub trait FftFloat:
    Copy
    + Default
    + Debug
    + PartialEq
    + PartialOrd
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Neg<Output = Self>
    + sealed::Sealed
{
    /// The nearest value of this type to `x`.
    fn from_f64(x: f64) -> Self;
    /// This value widened to `f64` (exact).
    fn to_f64(self) -> f64;
    /// The platform transform of this scalar ([`Native`]): Accelerate's
    /// for `f32` on macOS, none otherwise.
    #[doc(hidden)]
    type Native: Native<Self>;
}

impl FftFloat for f32 {
    type Native = native::F32;
    #[inline]
    fn from_f64(x: f64) -> Self {
        x as f32
    }
    #[inline]
    fn to_f64(self) -> f64 {
        f64::from(self)
    }
}

impl FftFloat for f64 {
    type Native = Unavailable;
    #[inline]
    fn from_f64(x: f64) -> Self {
        x
    }
    #[inline]
    fn to_f64(self) -> f64 {
        self
    }
}

/// A complex number: one bin of a spectrum, or one point of a complex
/// signal.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Complex<T> {
    /// Real part.
    pub re: T,
    /// Imaginary part.
    pub im: T,
}

impl<T: FftFloat> Complex<T> {
    /// `re + i·im`.
    #[inline]
    pub const fn new(re: T, im: T) -> Self {
        Self { re, im }
    }

    /// The complex conjugate, `re − i·im`.
    #[inline]
    pub fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }

    /// The squared magnitude, `re² + im²` (power, without the square
    /// root).
    #[inline]
    pub fn norm_sqr(self) -> T {
        self.re * self.re + self.im * self.im
    }

    /// The magnitude, `√(re² + im²)` (computed in `f64`, without
    /// overflow).
    #[inline]
    pub fn norm(self) -> T {
        T::from_f64(self.re.to_f64().hypot(self.im.to_f64()))
    }

    /// The phase in radians, in `(−π, π]`.
    #[inline]
    pub fn arg(self) -> T {
        T::from_f64(self.im.to_f64().atan2(self.re.to_f64()))
    }

    /// Both parts times a real `k`.
    #[inline]
    pub fn scale(self, k: T) -> Self {
        Self::new(self.re * k, self.im * k)
    }
}

impl<T: FftFloat> Add for Complex<T> {
    type Output = Self;
    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }
}

impl<T: FftFloat> Sub for Complex<T> {
    type Output = Self;
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }
}

impl<T: FftFloat> Mul for Complex<T> {
    type Output = Self;
    #[inline]
    fn mul(self, o: Self) -> Self {
        Self::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
}

/// A platform's transform of one length, planned at construction (never
/// on the audio thread). The same transforms as `stave_dsp`'s `Fft`, by
/// another algorithm: equal within rounding, not bit for bit.
///
/// Every call works in a [`Scratch`](Native::Scratch) of its own, made
/// with the plan: Accelerate's results depend on its buffer's alignment
/// (on an M1 a 64-byte-aligned buffer takes another code path from 256
/// points up), so a transform run in whatever buffer the caller holds
/// would give different bits from one allocation to the next. In the
/// scratch, always 64-byte aligned, the same input gives the same bits.
#[doc(hidden)]
pub trait Native<T>: Clone + Debug + Send + Sync + Sized {
    /// A transform's working buffer.
    type Scratch: Clone + Debug + Send;
    /// The plan for `len` points (complex) or samples (real), or `None`
    /// where the platform has none for that length.
    fn plan(len: usize) -> Option<Self>;
    /// A working buffer for this plan's transforms.
    fn scratch(&self) -> Self::Scratch;
    /// The forward complex transform of `data`, in place.
    fn forward(&self, data: &mut [Complex<T>], scratch: &mut Self::Scratch);
    /// The inverse complex transform, in place, without the `1/n`.
    fn inverse(&self, data: &mut [Complex<T>], scratch: &mut Self::Scratch);
    /// The forward real transform of `input` (`len` samples) into the
    /// `len/2 + 1` bins of `spectrum`.
    fn forward_real(&self, input: &[T], spectrum: &mut [Complex<T>], scratch: &mut Self::Scratch);
    /// The inverse of [`forward_real`](Self::forward_real): the `len/2 + 1`
    /// bins of `spectrum` into `output` (`len` samples, `n·x`, no `1/n`).
    fn inverse_real(&self, spectrum: &[Complex<T>], output: &mut [T], scratch: &mut Self::Scratch);
}

/// No platform transform: the type of a [`Native`] that never exists.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum Unavailable {}

impl<T> Native<T> for Unavailable {
    type Scratch = Unavailable;
    fn plan(_: usize) -> Option<Self> {
        None
    }
    fn scratch(&self) -> Unavailable {
        *self
    }
    fn forward(&self, _: &mut [Complex<T>], _: &mut Unavailable) {
        match *self {}
    }
    fn inverse(&self, _: &mut [Complex<T>], _: &mut Unavailable) {
        match *self {}
    }
    fn forward_real(&self, _: &[T], _: &mut [Complex<T>], _: &mut Unavailable) {
        match *self {}
    }
    fn inverse_real(&self, _: &[Complex<T>], _: &mut [T], _: &mut Unavailable) {
        match *self {}
    }
}

/// The `f32` platform transform: Accelerate's on macOS, none elsewhere
/// (and under Miri and the `portable` feature).
mod native {
    #[cfg(all(target_os = "macos", not(feature = "portable"), not(miri)))]
    pub type F32 = crate::accelerate::Plan;
    #[cfg(not(all(target_os = "macos", not(feature = "portable"), not(miri))))]
    pub type F32 = super::Unavailable;
}
