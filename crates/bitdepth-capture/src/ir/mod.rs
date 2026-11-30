//! **Impulse responses** — cabs through a mic, reverbs, rooms — from
//! repeated exponential sine sweeps (signal id `ess-v1`).
//!
//! ```text
//! let plan = ir::Plan::new(48_000, ir::Options::default())?;
//! let send = plan.signal();                 // play this
//! let result = ir::analyze(&plan, &recorded)?; // recorded: one Vec per return channel
//! ```
//!
//! The pipeline ([`analyze()`]):
//!
//! 1. **Deconvolve** each return channel once against one sweep by
//!    regularised spectral division (exact for the sweep actually sent;
//!    see the crate's `deconvolve` module). The N passes appear as N
//!    linear responses one period apart, each preceded by its harmonic
//!    responses (order `m` at `T·ln m / ln(f₂/f₁)` seconds before). The
//!    response is band-limited to the sweep's range: a causal low cut an
//!    octave below `start_hz` and a smooth skirt from `end_hz / 1.15` to
//!    `end_hz`, so it is exact across [`Plan::flat_band`] up to the low
//!    cut ([`Plan::low_cut`] applies the same filter to anything else).
//! 2. **Window** each pass's linear response: from the pass start to the
//!    tail length, and never closer than the 10th harmonic of the next
//!    pass. The harmonic responses fall outside and are dropped (their
//!    levels are reported in [`IrResult::harmonics_db`]).
//! 3. **Average** the passes. Deconvolution is linear, so averaging the
//!    N responses is the same as deconvolving the averaged recording;
//!    averaging after keeps the per-pass responses, which measure
//!    repeatability ([`IrResult::repeat_esr`]) and let a corrupted pass
//!    (a door slam) be dropped: a pass whose noise floor is more than
//!    6 dB above the median is excluded. Averaging N
//!    clean passes lowers the noise floor by 10·log₁₀ N dB (measured in
//!    the tests).
//! 4. **Trim** the start at the onset less a few frames of pre-roll (at
//!    least the band limit's own ringing, about 20 frames at 48 kHz), and
//!    the end where the decay first comes within 3 dB of the noise floor
//!    (followed in 10 ms blocks; the floor is the window's last tenth),
//!    with a 10 ms half-cosine fade.
//! 5. **Normalise** ([`Normalize`]).

mod analyze;
mod harmonics;
mod normalize;
mod options;
mod passes;
mod plan;
mod trim;

pub use analyze::{analyze, IrResult};
pub use normalize::Normalize;
pub use options::Options;
pub use plan::{Plan, SIGNAL_ID};
