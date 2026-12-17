//! Graceful degradation under CPU overload.
//!
//! A device callback that misses its deadline is heard as a click or a
//! dropout, and a run of them as static. The engine instead degrades the
//! way a pedal like the Chase Bliss Mood does — musically, and never with
//! a step in the audio:
//!
//! - [`Governor`] watches each callback's load against its deadline and
//!   keeps a [`Level`] with hysteresis (up at once, down slowly).
//! - The level reaches the processors (`Processor::degrade`), so those
//!   with quality modes or non-audio work (analysis taps) shed it first.
//! - The callback thread stops taking long work early as the level
//!   rises, so it is back on time even when the graph is not.
//! - A block the workers have not finished by the deadline is covered by
//!   [`Smear`]: a fading loop of the last good audio, joined without a
//!   step. The workers finish the block in the background and the song
//!   waits for it (the transport does not move over a smear), so nothing
//!   the graph makes is dropped: under a sustained overload the music
//!   slows and smears instead of breaking up.
//! - In serial mode there are no workers to finish a block in the
//!   background: a callback that ran past its period is followed by one
//!   smeared callback, so the device catches up instead of cascading.
//!
//! [`DegradeShared`] carries the level and why it degraded to the UI
//! thread; [`DegradeStats`] is its snapshot.

mod governor;
mod smear;

pub use governor::{Governor, Level};
pub use smear::{max_step, Smear, CHANNELS, FIX, GRAIN, HALF_LIFE_S, HISTORY};

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

/// Lock-free counters the audio thread writes and the UI reads.
#[derive(Debug)]
pub struct DegradeShared {
    level: AtomicU8,
    /// Smears are allowed (off while a take records: see
    /// [`crate::EngineHandle::set_smear_allowed`]).
    allowed: AtomicBool,
    load_ppm: AtomicU64,
    misses: AtomicU64,
    late_blocks: AtomicU64,
    ahead: AtomicU64,
    smeared_callbacks: AtomicU64,
    smeared_frames: AtomicU64,
    cascade_skips: AtomicU64,
    overruns: AtomicU64,
    level_ups: AtomicU64,
    level_downs: AtomicU64,
    peak_level: AtomicU8,
    frames_at: [AtomicU64; 4],
}

/// What the engine's degradation has done since the engine started.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DegradeStats {
    /// The level now.
    pub level: Level,
    /// The highest level reached.
    pub peak_level: Level,
    /// The governor's smoothed load (render time / period).
    pub load: f64,
    /// Smears are allowed (false while a take records).
    pub smear_allowed: bool,
    /// Blocks not ready when the device needed them (each was smeared
    /// over and played when ready, in order).
    pub misses: u64,
    /// Blocks played after a smear covered for them.
    pub late_blocks: u64,
    /// Blocks started a callback ahead, under a sustained overload.
    pub rendered_ahead: u64,
    /// Callbacks that played a smear (wholly or in part).
    pub smeared_callbacks: u64,
    /// Frames of smear played.
    pub smeared_frames: u64,
    /// Serial mode: callbacks smeared to let the device catch up after
    /// one ran past its period.
    pub cascade_skips: u64,
    /// Callbacks that still ran past their period (the callback thread
    /// was inside one long cluster, or smears were not allowed).
    pub overruns: u64,
    /// Steps up and down between levels.
    pub level_ups: u64,
    pub level_downs: u64,
    /// Frames played at each level (index = level).
    pub frames_at: [u64; 4],
}

impl Default for DegradeShared {
    fn default() -> Self {
        Self {
            level: AtomicU8::new(0),
            allowed: AtomicBool::new(true),
            load_ppm: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            late_blocks: AtomicU64::new(0),
            ahead: AtomicU64::new(0),
            smeared_callbacks: AtomicU64::new(0),
            smeared_frames: AtomicU64::new(0),
            cascade_skips: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            level_ups: AtomicU64::new(0),
            level_downs: AtomicU64::new(0),
            peak_level: AtomicU8::new(0),
            frames_at: Default::default(),
        }
    }
}

/// What one callback did, for [`DegradeShared::record`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Callback {
    pub frames: usize,
    pub smeared: usize,
    pub missed: bool,
    pub late_block: bool,
    pub ahead: bool,
    pub cascade_skip: bool,
    pub overran: bool,
}

impl DegradeShared {
    pub(crate) fn allowed(&self) -> bool {
        self.allowed.load(Ordering::Relaxed)
    }

    pub(crate) fn set_allowed(&self, on: bool) {
        self.allowed.store(on, Ordering::Relaxed);
    }

    /// The level now (any thread).
    pub fn level(&self) -> Level {
        Level::from_u8(self.level.load(Ordering::Relaxed))
    }

    /// Count one callback (audio thread; relaxed adds only).
    pub(crate) fn record(&self, cb: Callback, before: Level, after: Level, load: f64) {
        let add = |a: &AtomicU64, n: u64| {
            if n > 0 {
                a.fetch_add(n, Ordering::Relaxed);
            }
        };
        add(&self.misses, u64::from(cb.missed));
        add(&self.late_blocks, u64::from(cb.late_block));
        add(&self.ahead, u64::from(cb.ahead));
        add(&self.smeared_callbacks, u64::from(cb.smeared > 0));
        add(&self.smeared_frames, cb.smeared as u64);
        add(&self.cascade_skips, u64::from(cb.cascade_skip));
        add(&self.overruns, u64::from(cb.overran));
        add(&self.frames_at[after as usize], cb.frames as u64);
        if after > before {
            add(&self.level_ups, 1);
        } else if after < before {
            add(&self.level_downs, 1);
        }
        self.level.store(after as u8, Ordering::Relaxed);
        self.peak_level.fetch_max(after as u8, Ordering::Relaxed);
        self.load_ppm
            .store((load.clamp(0.0, 1e6) * 1e6) as u64, Ordering::Relaxed);
    }

    /// A snapshot (any thread).
    pub fn snapshot(&self) -> DegradeStats {
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        DegradeStats {
            level: self.level(),
            peak_level: Level::from_u8(self.peak_level.load(Ordering::Relaxed)),
            load: get(&self.load_ppm) as f64 / 1e6,
            smear_allowed: self.allowed(),
            misses: get(&self.misses),
            late_blocks: get(&self.late_blocks),
            rendered_ahead: get(&self.ahead),
            smeared_callbacks: get(&self.smeared_callbacks),
            smeared_frames: get(&self.smeared_frames),
            cascade_skips: get(&self.cascade_skips),
            overruns: get(&self.overruns),
            level_ups: get(&self.level_ups),
            level_downs: get(&self.level_downs),
            frames_at: std::array::from_fn(|i| get(&self.frames_at[i])),
        }
    }
}
