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
    let a = x.abs();
    if (DENORMAL_FLOOR..=f32::MAX).contains(&a) {
        x
    } else {
        flushed()
    }
}

/// [`feedback`]'s f64 twin, at [`flush64`]'s floor.
#[inline]
pub fn feedback64(x: f64) -> f64 {
    let a = x.abs();
    if (1.0e-30..=f64::MAX).contains(&a) {
        x
    } else {
        flushed()
    }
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

/// f64 twin, for the f64-state LF one-poles: their whole point
/// is precision near unity poles, so they keep their own state class.
/// 1e-30 ≈ −600 dB — far below the f64 recursion's own error floor.
/// Non-finite maps to `0.0`, as in [`flush`].
#[inline]
pub fn flush64(x: f64) -> f64 {
    let a = x.abs();
    if (1.0e-30..=f64::MAX).contains(&a) {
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
