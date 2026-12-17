//! The device path's deadline guard: render what fits in the callback's
//! time, smear over what does not (see [`crate::degrade`]).
//!
//! In parallel mode, worker 0 (the callback thread) launches the block on
//! the pool, starts clusters itself until [`HELP`] of the period if
//! their last cost (and a quarter more) fits before [`BUDGET`] of the
//! period — never one that ran as if asleep — and waits for the rest
//! only until [`BUDGET`]. A block not
//! finished by then is left in flight: the callback plays a smear and
//! returns on time, the pool finishes the block, and a later callback
//! plays it, joined to the smear. While a block is in flight nothing else
//! touches the schedule (no commands are taken in, no block starts) and
//! the transport stays where the block began: the song waits.
//!
//! Under a sustained overload ([`Level::Smear`]) the guard renders one
//! block ahead: the callback that plays a finished block starts the next
//! on the pool and returns, and the next callback plays it if it is
//! ready (and smears if not). A block may then take most of two periods
//! without a smear, for one block of extra latency while the overload
//! lasts; when the level falls the next block is rendered in its own
//! callback again, with no gap.
//!
//! In serial mode the callback thread is the only worker and cannot leave
//! a block: a callback that ran past its period is followed by one that
//! smears instead of rendering, so the device catches up at once instead
//! of every following callback starting late.
//!
//! Smears are not allowed while a take records (the take would lose the
//! input frames of the smeared callbacks): blocks are then waited for, as
//! before, and only the processors' degradation applies.

use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use super::AudioEngine;
use crate::degrade::{Callback, Governor, Level, Smear};
use crate::exec::{
    block_done, help, launch_block, run_parallel, run_parallel_until, run_serial, Window,
};
use crate::ftz::FlushToZero;

/// Share of the period the callback may take before a block it has not
/// finished is smeared over: the rest is the device layer's margin.
pub const BUDGET: f64 = 0.85;

/// Share of the period the callback thread helps for, by level; also how
/// long it helps a block it starts ahead.
pub const HELP: [f64; 4] = [0.7, 0.7, 0.6, 0.5];

/// A block left to the pool by a callback that ran out of time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Flight {
    /// The block's frames.
    frames: usize,
    /// Frames of it already played (a later callback shorter than it).
    played: usize,
    /// When it started, and the period of the callback that started it.
    began: Instant,
    period: f64,
    /// A callback has already found it not ready (counted as a miss).
    missed: bool,
}

/// The device path's degradation state, owned by the audio side.
pub(crate) struct Guard {
    governor: Governor,
    smear: Smear,
    flight: Option<Flight>,
    /// Serial mode: the last callback ran past its period.
    overran: bool,
}

impl Guard {
    pub(super) fn new(sample_rate: f64) -> Self {
        Self {
            governor: Governor::new(sample_rate),
            smear: Smear::new(sample_rate),
            flight: None,
            overran: false,
        }
    }

    /// Start afresh at a new rate (off the audio thread; no flight).
    pub(super) fn reset(&mut self, sample_rate: f64) {
        debug_assert!(self.flight.is_none());
        self.governor = Governor::new(sample_rate);
        self.smear.reset(sample_rate);
        self.overran = false;
    }
}

impl AudioEngine {
    /// The device path of [`Self::process_at`].
    pub(super) fn process_guarded(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) {
        if frames == 0 {
            return;
        }
        let _ftz = FlushToZero::engage();
        let start = Instant::now();
        let period = frames as f64 / self.sample_rate;
        let level = self.guard.governor.level();
        let allowed = self.degrade.allowed();
        let mut cb = Callback {
            frames,
            ..Callback::default()
        };
        let mut written = 0;
        // What the governor hears: render time / period. A block still
        // in flight counts the time it has taken so far.
        let mut load = None;

        let parallel = self.pool.as_ref().is_some_and(|p| p.shared.workers > 0);
        if let Some(f) = self.guard.flight {
            if !self.flight_done() {
                self.guard.smear.fill(outputs, 0, frames);
                cb.smeared = frames;
                cb.missed = !f.missed;
                self.guard.flight = Some(Flight { missed: true, ..f });
                let taken = f.began.elapsed().as_secs_f64() / f.period;
                self.end_callback(start, period, cb, level, Some(taken));
                return;
            }
            if f.played == 0 {
                // How long it really took: when its last cluster finished.
                let finished = self.current.as_deref().map(|s| s.finished_at());
                load =
                    finished.map(|t| t.saturating_duration_since(f.began).as_secs_f64() / f.period);
            }
            written = self.land_flight(outputs, frames);
            cb.late_block = f.missed;
            if written == frames && self.guard.flight.is_none() && level == Level::Smear && allowed
            {
                cb.ahead = self.launch_ahead(inputs, frames, period);
                self.end_callback(start, period, cb, level, load);
                return;
            }
        }

        if !parallel && std::mem::take(&mut self.guard.overran) && allowed && written == 0 {
            self.guard.smear.fill(outputs, 0, frames);
            cb.smeared = frames;
            cb.cascade_skip = true;
            self.end_callback(start, period, cb, level, Some(0.0));
            return;
        }

        if self.guard.flight.is_none() && written < frames {
            self.intake((frames - written).min(self.max_block));
        }
        let at = |share: f64| start + Duration::from_secs_f64(period * share);
        let window = Window {
            until: at(HELP[level as usize]),
            deadline: at(BUDGET),
        };
        while written < frames && self.guard.flight.is_none() {
            let n = self.next_block((frames - written).min(self.max_block));
            let began = Instant::now();
            let done = if !self.begin_block(inputs, written, n, level) {
                true
            } else {
                let s = self
                    .current
                    .as_deref()
                    .expect("a begun block has a schedule");
                match &self.pool {
                    Some(p) if parallel && allowed => {
                        run_parallel_until(s, &p.shared, &mut self.scratch, window)
                    }
                    Some(p) => {
                        run_parallel(s, &p.shared, &mut self.scratch);
                        true
                    }
                    None => {
                        run_serial(s, &mut self.scratch, &self.fault);
                        true
                    }
                }
            };
            if !done {
                self.guard.flight = Some(Flight {
                    frames: n,
                    played: 0,
                    began,
                    period,
                    missed: true,
                });
                cb.missed = true;
                self.guard.smear.fill(outputs, written, frames - written);
                cb.smeared += frames - written;
                load = Some(began.elapsed().as_secs_f64() / period);
                break;
            }
            self.finish_block(outputs, written, n);
            self.guard.smear.pass(outputs, written, n);
            written += n;
        }
        self.end_callback(start, period, cb, level, load);
    }

    /// Start the next block on the pool and leave it in flight, for the
    /// next callback of `frames` frames to play, on this callback's
    /// `inputs`. False if there is nothing to run (no schedule, a fault)
    /// or no pool.
    fn launch_ahead(&mut self, inputs: &[&[f32]], frames: usize, period: f64) -> bool {
        if !self.pool.as_ref().is_some_and(|p| p.shared.workers > 0) {
            return false;
        }
        self.intake(frames.min(self.max_block));
        let n = self.next_block(frames.min(self.max_block));
        let level = self.guard.governor.level();
        if !self.begin_block(inputs, 0, n, level) {
            return false;
        }
        let (Some(s), Some(p)) = (self.current.as_deref(), &self.pool) else {
            return false;
        };
        let began = Instant::now();
        launch_block(s, &p.shared);
        // This callback's own time is what bounds the help: the block is
        // not due until the next one.
        let at = |share: f64| began + Duration::from_secs_f64(period * share);
        let window = Window {
            until: at(HELP[Level::Normal as usize]),
            deadline: at(BUDGET),
        };
        help(s, &p.shared, &mut self.scratch, window);
        self.guard.flight = Some(Flight {
            frames: n,
            played: 0,
            began,
            period,
            missed: false,
        });
        true
    }

    /// The flight's next frames (as many as fit in `frames`) to the start
    /// of `outputs`, joined to the smear before them; the transport moves
    /// past the block once all of it has played. Returns the frames
    /// written.
    fn land_flight(&mut self, outputs: &mut [&mut [f32]], frames: usize) -> usize {
        let Some(mut f) = self.guard.flight else {
            return 0;
        };
        let len = (f.frames - f.played).min(frames);
        self.copy_out(outputs, 0, f.played, len, f.frames);
        self.guard.smear.pass(outputs, 0, len);
        f.played += len;
        if f.played == f.frames {
            self.guard.flight = None;
            self.advance(f.frames);
        } else {
            self.guard.flight = Some(f);
        }
        len
    }

    /// Whether the block in flight has finished (true with none).
    fn flight_done(&self) -> bool {
        self.guard.flight.is_none() || self.current.as_deref().is_none_or(block_done)
    }

    /// Off the audio thread (a render, a reconfigure, the engine
    /// dropped): wait for a block in flight and drop what it has not
    /// played, moving the transport past it.
    pub(super) fn settle_flight(&mut self) {
        let Some(f) = self.guard.flight else {
            return;
        };
        while !self.flight_done() {
            std::thread::yield_now();
        }
        self.guard.flight = None;
        self.advance(f.frames);
    }

    /// Statistics, the governor and the counters for one callback.
    fn end_callback(
        &mut self,
        start: Instant,
        period: f64,
        mut cb: Callback,
        before: Level,
        load: Option<f64>,
    ) {
        self.publish_position();
        let util = start.elapsed().as_secs_f64() / period;
        cb.overran = util > 1.0;
        self.guard.overran = cb.overran;
        let load = load.unwrap_or(util);
        // The DSP meter shows what the graph asks for (a block that took
        // a period and a half reads 150%), not how soon the callback came
        // back: under the guard that stays under the deadline, overloaded
        // or not.
        self.stats.record(load.max(util));
        let after = self
            .guard
            .governor
            .observe(load, cb.missed || cb.overran, cb.frames);
        self.degrade
            .record(cb, before, after, self.guard.governor.ewma());
    }
}
