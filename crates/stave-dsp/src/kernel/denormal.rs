//! Denormal handling. Subnormal floats are catastrophically slow on x86 —
//! filter feedback loops can sit on tiny tails that take 100x longer to
//! process. Flush small values to zero in filter state to avoid this.
//!
//! The same flush also maps NaN/±inf to zero: every call site is
//! recursive state, where one non-finite sample would otherwise poison
//! the state forever (until `reset`). Finite values are untouched
//! bit-for-bit — the check is the same two compares, arranged so a NaN
//! fails them.
//!
//! **Which form a site takes.** [`flush`] and [`feedback`] (and their
//! f64 twins) return the same value for every input; they differ in what
//! the processor waits for. `flush` is a select: the value is not ready
//! until both compares are, about 9 cycles on Apple Silicon. `feedback`
//! is a branch predicted "kept": the value goes straight on, for a few
//! more instructions. So the form is chosen by what the flushed value
//! feeds:
//!
//! * [`feedback`] where the value is what the loop waits on: a state
//!   that returns into itself within a few operations (a biquad's, a
//!   one-pole's, an SVF's: the stage *is* that recursion and costs its
//!   latency), the output of one section into the next of a series, or
//!   a value that decides a data-dependent branch downstream (a section
//!   in front of `tanh`).
//! * [`flush`] everywhere else: where something longer bounds the loop
//!   (a section after a `tanh` and a polynomial: its extra instructions
//!   buy nothing), behind a delay line, and in any loop the compiler
//!   vectorises across independent values (a call in the body stops it).
//!
//! Measured on an M1, cycles a sample, select against branch: a biquad
//! 22.2 against 13.5, a one-pole 18.2 against 10.2, six bells in series
//! 63.4 against 49.2; SmoothSat's two sections after its shaper 75.8
//! against 84.9 the other way. A type used both ways offers both
//! (`Biquad::tick` and `Biquad::tick_select`).
//!
//! Where the best form differs by target, the site names its class and
//! this module maps it: [`BESIDE_OTHER_WORK`] (a recursion stepped beside
//! other per-sample work) is the select on x86_64 and the branch on
//! Apple Silicon.
//!
//! The test `feedback` branches on takes the form each target branches
//! on fastest (`kept`: one integer compare on x86_64, two float compares
//! elsewhere), the same predicate either way.

/// If `|x|` is below this, treat as zero. about −400 dB — far below any audible or measurable floor — well below
/// audible.
pub const DENORMAL_FLOOR: f32 = 1.0e-20;

/// `0.0` for tiny (`|x| < DENORMAL_FLOOR`) or non-finite `x`, else `x`.
#[inline]
pub fn flush(x: f32) -> f32 {
    let a = x.abs();
    // NaN fails both compares; ±inf fails the second.
    if (DENORMAL_FLOOR..=f32::MAX).contains(&a) {
        x
    } else {
        0.0
    }
}

/// The zero a flushed value becomes, out of line and marked cold: the
/// call keeps [`feedback`]'s test a branch the processor predicts.
#[cold]
#[inline(never)]
fn flushed<T: Default>() -> T {
    T::default()
}

/// [`flush`] for a value on a scalar feedback path (a filter's state
/// from one sample to the next): the same value for every `x`, with
/// the test a predicted branch instead of a select. A select waits for
/// both compares before the state can feed the next sample, which adds
/// their latency to a recursion that is nothing but latency; a branch
/// predicted "kept" lets the state through at once and is wrong only
/// when a tail crosses the floor. Not for a loop the compiler
/// vectorises across independent values ([`flush`] there: a call in the
/// loop body would stop it).
#[inline]
pub fn feedback(x: f32) -> f32 {
    if kept(x) {
        x
    } else {
        flushed()
    }
}

/// [`feedback`]'s f64 twin, at [`flush64`]'s floor.
#[inline]
pub fn feedback64(x: f64) -> f64 {
    if kept64(x) {
        x
    } else {
        flushed()
    }
}

/// The two forms of the flush, as a value a site holds: [`feedback`]
/// (a predicted branch) or [`flush`] (a select). The same value either
/// way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Feedback,
    Flush,
}

impl Form {
    /// `x` flushed in this form.
    #[inline(always)]
    pub fn apply(self, x: f32) -> f32 {
        match self {
            Form::Feedback => feedback(x),
            Form::Flush => flush(x),
        }
    }
}

/// The form for a recursion stepped one sample at a time beside other
/// work the processor runs alongside it (a retune each sample, a second
/// band's sections), where the loop is bound by throughput rather than
/// by the recursion's own latency. Measured per target, the swept Svf
/// and two LR4 crossovers side by side (`svf-swept`, `lr4-pair`):
///
/// * x86_64 (i9-9900, ms for the same samples, 11 rounds, main's
///   select / the branch / the select here): svf-swept 847 / 853 / 829,
///   lr4-pair 771 / 852 / 769 (in an earlier run the branch was 9% over
///   main on svf-swept) — the branch's test is more instructions than
///   the select, and here the select is off the critical path. The
///   two-lane test of both states at once (`flush_pair`, one `cmpps`
///   and one branch) was slower still: 493 against main's 453, 458
///   against 392.
/// * Apple Silicon (M1, cycles a sample, branch / select): svf-swept
///   23.5 / 35.9, lr4-pair 28.3 / 28.6 — the branch.
pub const BESIDE_OTHER_WORK: Form = if cfg!(target_arch = "x86_64") {
    Form::Flush
} else {
    Form::Feedback
};

/// Whether [`feedback`] keeps `x` (`DENORMAL_FLOOR ≤ |x| ≤ f32::MAX`;
/// never a NaN), in the form each target branches on fastest; both
/// forms are the same predicate (`tests::the_kept_tests_agree`).
///
/// * x86_64: `kept_by_bits`, one integer compare and one fused jump.
///   The two float compares are two `ucomiss` and two jumps, which do
///   not fuse: where a loop is bound by throughput rather than by its
///   recursion the extra jumps cost more than the select they replace.
///   i9-9900, ms for the same samples, main's select / two compares /
///   one compare: an Svf retuned every sample 461 / 499 / 485, two LR4
///   crossovers 415 / 521 / 455, six bells 653 / 562 / 513, Bloom's
///   strip 865 / 763 / 731; a biquad 276 / 178 / 181.
/// * elsewhere: `kept_by_compares`. On Apple Silicon the integer form
///   cost a biquad 13.6 -> 26.2 cycles a sample and a one-pole 10.2 ->
///   23.1.
#[inline(always)]
fn kept(x: f32) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        kept_by_bits(x)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kept_by_compares(x)
    }
}

/// [`kept`] for f64, at [`flush64`]'s floor, in the same form.
#[inline(always)]
fn kept64(x: f64) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        kept64_by_bits(x)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kept64_by_compares(x)
    }
}

/// [`kept`] as two float compares, as [`flush`] tests (a NaN fails
/// both, ±inf the second).
#[cfg(any(test, not(target_arch = "x86_64")))]
#[inline(always)]
fn kept_by_compares(x: f32) -> bool {
    (DENORMAL_FLOOR..=f32::MAX).contains(&x.abs())
}

/// [`kept64`] as two float compares.
#[cfg(any(test, not(target_arch = "x86_64")))]
#[inline(always)]
fn kept64_by_compares(x: f64) -> bool {
    (FLUSH64_FLOOR..=f64::MAX).contains(&x.abs())
}

/// [`kept`] as one integer compare on the magnitude's bits: finite
/// non-negative floats order as their bits do, and the infinity and
/// every NaN lie above `f32::MAX`'s, so `FLOOR ≤ |x| ≤ MAX` is
/// `bits(|x|) − bits(FLOOR) ≤ bits(MAX) − bits(FLOOR)` in wrapping
/// unsigned arithmetic (a magnitude under the floor wraps high).
#[cfg(any(test, target_arch = "x86_64"))]
#[inline(always)]
fn kept_by_bits(x: f32) -> bool {
    const FLOOR: u32 = DENORMAL_FLOOR.to_bits();
    let magnitude = x.to_bits() & !(1 << 31);
    magnitude.wrapping_sub(FLOOR) <= f32::MAX.to_bits() - FLOOR
}

/// [`kept64`] as one integer compare, as [`kept_by_bits`].
#[cfg(any(test, target_arch = "x86_64"))]
#[inline(always)]
fn kept64_by_bits(x: f64) -> bool {
    const FLOOR: u64 = FLUSH64_FLOOR.to_bits();
    let magnitude = x.to_bits() & !(1 << 63);
    magnitude.wrapping_sub(FLOOR) <= f64::MAX.to_bits() - FLOOR
}

/// `x` if finite, else `0.0` — the guard for recursive paths that must
/// stay bit-exact for tiny finite values (Loop/Chain feedback), where
/// [`flush`]'s denormal floor would change results.
#[inline]
pub fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

/// An output sample with f32's subnormal range (`|x| <
/// f32::MIN_POSITIVE`, about −760 dBFS) read as zero; every other value,
/// non-finite included, unchanged bit for bit. For a stage whose f64
/// state decays through f32's subnormals on its way out (its own
/// recursion, in f64, is not slowed; the next stage's would be), so no
/// stage hands one on (DSP.md R6).
#[inline]
pub fn normal(x: f32) -> f32 {
    if x.is_subnormal() {
        0.0
    } else {
        x
    }
}

/// [`normal`] of an f64 result rounded to f32: a stage's f64 output as
/// its sample.
#[inline]
pub fn normal64(x: f64) -> f32 {
    normal(x as f32)
}

/// In-place flush over a slice.
#[inline]
pub fn flush_slice(buf: &mut [f32]) {
    for s in buf.iter_mut() {
        *s = flush(*s);
    }
}

/// [`flush64`]'s floor.
const FLUSH64_FLOOR: f64 = 1.0e-30;

/// f64 twin, for the f64-state LF one-poles: their whole point
/// is precision near unity poles, so they keep their own state class.
/// 1e-30 ≈ −600 dB — far below the f64 recursion's own error floor.
/// Non-finite maps to `0.0`, as in [`flush`].
#[inline]
pub fn flush64(x: f64) -> f64 {
    let a = x.abs();
    if (FLUSH64_FLOOR..=f64::MAX).contains(&a) {
        x
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The feedback forms are the flushes, bit for bit: across the
    /// floor, at both zeros, at the ends of the scale and where the
    /// value is not a number.
    #[test]
    fn feedback_is_flush_to_the_bit() {
        let mut values = vec![0.0f64, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        for floor in [f64::from(DENORMAL_FLOOR), 1.0e-30] {
            for step in -4..=4 {
                // The floor and its neighbours, either side and sign.
                let near = f64::from_bits((floor.to_bits() as i64 + step) as u64);
                values.extend([near, -near]);
            }
        }
        values.extend([f64::from(f32::MAX), f64::MAX, f64::MIN_POSITIVE, 5e-324]);
        let mut x = 1.0e-45f64;
        while x < 1.0e40 {
            values.extend([x, -x]);
            x *= 1.7;
        }
        for x in values {
            assert_eq!(feedback64(x).to_bits(), flush64(x).to_bits(), "{x:e}");
            let narrow = x as f32;
            assert_eq!(
                feedback(narrow).to_bits(),
                flush(narrow).to_bits(),
                "{narrow:e}"
            );
        }
        let floor = DENORMAL_FLOOR.to_bits();
        for bits in floor - 4..=floor + 4 {
            let x = f32::from_bits(bits);
            assert_eq!(feedback(x).to_bits(), flush(x).to_bits(), "{x:e}");
            assert_eq!(feedback(-x).to_bits(), flush(-x).to_bits(), "{x:e}");
        }
    }

    /// Both forms of the kept test are one predicate, whichever this
    /// target uses: bit patterns across the whole of f32 (NaNs and both
    /// signs included), f64 in the same steps of its top bits, and each
    /// floor and its neighbours.
    #[test]
    fn the_kept_tests_agree() {
        let mut patterns: Vec<u32> = (0..=u32::MAX).step_by(4_099).collect();
        for edge in [
            DENORMAL_FLOOR.to_bits(),
            f32::MAX.to_bits(),
            f32::INFINITY.to_bits(),
        ] {
            for bits in edge - 2..=edge + 2 {
                patterns.extend([bits, bits | 1 << 31]);
            }
        }
        for bits in patterns {
            let x = f32::from_bits(bits);
            assert_eq!(kept_by_bits(x), kept_by_compares(x), "{bits:#x}");
            let wide = f64::from_bits(u64::from(bits) << 32 | u64::from(bits));
            assert_eq!(kept64_by_bits(wide), kept64_by_compares(wide), "{bits:#x}");
        }
        for edge in [
            FLUSH64_FLOOR.to_bits(),
            f64::MAX.to_bits(),
            f64::INFINITY.to_bits(),
        ] {
            for bits in edge - 2..=edge + 2 {
                for x in [f64::from_bits(bits), -f64::from_bits(bits)] {
                    assert_eq!(kept64_by_bits(x), kept64_by_compares(x), "{x:e}");
                }
            }
        }
    }

    #[test]
    fn flush_zeroes_tiny_and_non_finite_and_keeps_the_rest_bit_exact() {
        for x in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e-30,
            -1e-25,
            0.0,
        ] {
            assert_eq!(flush(x).to_bits(), 0.0f32.to_bits(), "{x}");
        }
        for x in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e-31,
            -1e-35,
            0.0,
        ] {
            assert_eq!(flush64(x).to_bits(), 0.0f64.to_bits(), "{x}");
        }
        for x in [
            DENORMAL_FLOOR,
            -DENORMAL_FLOOR,
            1.0,
            -0.5,
            f32::MAX,
            f32::MIN,
            1e-19,
        ] {
            assert_eq!(flush(x).to_bits(), x.to_bits(), "{x}");
        }
        for x in [1.0e-30f64, 1.0, f64::MAX, f64::MIN] {
            assert_eq!(flush64(x).to_bits(), x.to_bits(), "{x}");
        }
        for x in [1e-40f32, -1e-45, f32::MIN_POSITIVE / 2.0] {
            assert_eq!(normal(x).to_bits(), 0.0f32.to_bits(), "{x}");
        }
        for x in [
            f32::MIN_POSITIVE,
            -1e-30,
            0.0,
            1.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            assert_eq!(normal(x).to_bits(), x.to_bits(), "{x}");
        }
        assert!(normal(f32::NAN).is_nan());
        assert_eq!(normal64(1e-40).to_bits(), 0.0f32.to_bits());
        assert_eq!(normal64(0.25).to_bits(), 0.25f32.to_bits());
        assert_eq!(finite_or_zero(f32::NAN), 0.0);
        assert_eq!(finite_or_zero(1e-40).to_bits(), 1e-40f32.to_bits());
    }
}
