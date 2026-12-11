//! Run-time code levels: safe code compiled a second time for a wider
//! instruction set, run only where the processor has it.
//!
//! A kernel written on `Lanes` (or any loop the compiler vectorises)
//! takes the width the build targets: x86_64's baseline is SSE2's 128
//! bits, while most x86_64 machines Bloom and the plugins run on have
//! AVX2 and FMA (x86-64-v3). [`Level::run`] runs a [`Body`] inside a
//! function compiled for AVX2 and FMA: the body, and everything it
//! inlines, is code-generated for that level, so its vector loops run
//! 256 bits wide. One binary runs on every x86_64 processor: the level
//! is found once ([`Level::detect`], at construction, never on the audio
//! thread) and the baseline path is the same body, called directly
//! ([`Level::BASELINE`] is how a test runs the other side).
//!
//! Bit-identical by construction: wider registers do not change a
//! lane's arithmetic, and Rust never contracts `a * b + c` into a fused
//! multiply-add, so FMA being enabled changes no result (each user holds
//! that with a test comparing both levels to the bit).

/// The instruction set a kernel runs at. Opaque: the only way to a
/// wider level is [`Level::detect`] on a processor that has it, which is
/// what makes [`Level::run`] sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Level(Set);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Set {
    /// The build target's baseline (SSE2 on x86_64; NEON on aarch64).
    #[default]
    Baseline,
    /// x86-64-v3's vector set: AVX, AVX2 and FMA.
    #[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
    V3,
}

/// The work a [`Level`] runs: a value holding its inputs, consumed by
/// [`run`](Body::run).
///
/// Implement `run` with `#[inline(always)]`. The level's function then
/// inlines all of it, however large, and code-generates it for that
/// level; a closure is inlined only while the compiler judges it small,
/// and a WaveNet's or a convolver's block step is not (measured: the
/// closure ran at the baseline, no gain).
pub trait Body {
    type Output;
    fn run(self) -> Self::Output;
}

impl Level {
    /// The build target's baseline: what every processor of it runs.
    pub const BASELINE: Level = Level(Set::Baseline);

    /// The widest level this processor runs. Always the baseline off
    /// x86_64, under Miri and with the `portable` feature. The first
    /// call asks the processor (`cpuid`, through std's cache); call it
    /// where a stage is built, not in `process`.
    pub fn detect() -> Self {
        #[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
        {
            if std::is_x86_feature_detected!("avx")
                && std::is_x86_feature_detected!("avx2")
                && std::is_x86_feature_detected!("fma")
            {
                return Level(Set::V3);
            }
        }
        Level::BASELINE
    }

    /// Whether this is wider than the baseline.
    pub fn is_wide(self) -> bool {
        self.0 != Set::Baseline
    }

    /// `body.run()`, code-generated for this level.
    #[inline]
    pub fn run<B: Body>(self, body: B) -> B::Output {
        match self.0 {
            Set::Baseline => body.run(),
            #[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
            Set::V3 => {
                // SAFETY: `Set::V3` is private and made only by `detect`,
                // after it found AVX, AVX2 and FMA on this processor, so
                // the instructions `v3` is compiled with exist here.
                unsafe { v3(body) }
            }
        }
    }
}

/// `body.run()` with AVX, AVX2 and FMA enabled for everything it inlines.
///
/// # Safety
/// The processor must have AVX, AVX2 and FMA.
#[cfg(all(target_arch = "x86_64", not(feature = "portable"), not(miri)))]
#[target_feature(enable = "avx,avx2,fma")]
#[inline]
unsafe fn v3<B: Body>(body: B) -> B::Output {
    body.run()
}
