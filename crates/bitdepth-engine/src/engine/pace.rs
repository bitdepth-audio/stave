//! When a parallel engine runs a block on the calling thread alone.
//!
//! Waking the pool costs the callback a kernel call and the workers a
//! trip through the scheduler: in a light session more than the work the
//! workers then do. Left asleep they cost nothing, but the whole block
//! falls on one thread, so a block whose work was spread over four
//! threads now takes all of it on one: several plug-ins starting notes
//! on the same beat line up in one block, and that block, not the mean,
//! is the one that drops out.
//!
//! So the rule is the worst block's, not the mean's. On the pool, the
//! engine keeps the worst block of at least the last [`WINDOW`] seconds
//! twice over: as the callback took it (`wall`), and as the work every
//! thread did in it added up (`work`: what one thread alone would have to
//! do, without the waking and the waiting). The workers are left asleep
//! only when that worst work is under [`GO`] of the limit an alone block
//! is held to: [`BACK`] of the pool's worst block, and never more than
//! [`CAP`]. So the worst block alone is predicted at under 0.72 of the
//! pool's worst, and held under 0.9 of it: a single block alone above
//! its limit brings the workers back at once, and the next try waits
//! twice as long. In doubt, the pool: every graph change and transport
//! command starts the window again with the workers.

/// Seconds of audio the worst block is taken over: two bars at 120 bpm,
/// so a part that starts notes once a bar is in it twice.
pub(crate) const WINDOW: f64 = 4.0;
/// Alone is tried only when the window's worst work is at most this
/// share of the limit an alone block is held to.
const GO: f64 = 0.8;
/// An alone block is held to this share of the pool's worst block: the
/// worst block alone stays a tenth below the worst block on the pool.
const BACK: f64 = 0.9;
/// And never above half the period, however late the pool's worst was.
const CAP: f64 = 0.5;
/// The most seconds of pool a session waits before trying alone again.
/// It doubles each time a block alone crossed its limit, so a session
/// near the line is tried rarely.
const PATIENCE: f64 = 512.0;

/// The largest value of the last [`WINDOW`] to twice that many seconds,
/// kept as two spans of [`WINDOW`]: the one being filled and the one
/// before it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Worst {
    now: f64,
    before: f64,
    /// Seconds in `now`.
    filled: f64,
}

impl Worst {
    const EMPTY: Self = Self {
        now: 0.0,
        before: 0.0,
        filled: 0.0,
    };

    fn take(&mut self, value: f64, seconds: f64) {
        self.now = self.now.max(value);
        self.filled += seconds;
        if self.filled >= WINDOW {
            self.before = self.now;
            self.now = 0.0;
            self.filled = 0.0;
        }
    }

    fn get(self) -> f64 {
        self.now.max(self.before)
    }
}

/// Where the next block runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// On the pool, measuring: `played` seconds since the window began.
    Pool {
        played: f64,
        wall: Worst,
        work: Worst,
    },
    /// On the calling thread alone, while no block is above `limit`.
    Alone { limit: f64 },
}

/// Whether the next block runs on the calling thread alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pace {
    state: State,
    /// Seconds of pool a try waits for (at least [`WINDOW`]).
    wait: f64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            state: State::POOL,
            wait: WINDOW,
        }
    }
}

impl State {
    const POOL: Self = Self::Pool {
        played: 0.0,
        wall: Worst::EMPTY,
        work: Worst::EMPTY,
    };
}

impl Pace {
    /// Whether the next block runs without the workers.
    #[inline]
    pub(crate) fn alone(self) -> bool {
        matches!(self.state, State::Alone { .. })
    }

    /// Back to the workers and a fresh window, the safe side: after a
    /// graph change or a transport command, when what a block costs may
    /// have changed (every sleeping node wakes when playback starts).
    pub(crate) fn restart(&mut self) {
        *self = Self::default();
    }

    /// Take one callback's cost. `wall` is the callback's time and `work`
    /// the time every thread spent working in it, added up (worker 0's
    /// waiting for the others left out), both as fractions of the period;
    /// `seconds` is the audio it rendered.
    pub(crate) fn took(&mut self, wall: f64, work: f64, seconds: f64) {
        match &mut self.state {
            State::Alone { limit } => {
                if wall > *limit {
                    self.state = State::POOL;
                    self.wait = (self.wait * 2.0).min(PATIENCE);
                }
            }
            State::Pool {
                played,
                wall: worst_wall,
                work: worst_work,
            } => {
                worst_wall.take(wall, seconds);
                worst_work.take(work, seconds);
                *played += seconds;
                let limit = (worst_wall.get() * BACK).min(CAP);
                if *played >= self.wait && worst_work.get() <= limit * GO {
                    self.state = State::Alone { limit };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Pace, BACK, CAP, GO, PATIENCE, WINDOW};

    /// Blocks of 1/128 s: a sum of them is exact, so a window ends on
    /// the block the test expects.
    const BLOCK: f64 = 1.0 / 128.0;

    /// `seconds` of blocks of `work`, which take `wall` on the pool and
    /// their work alone; whether the last left the workers asleep.
    fn after(pace: &mut Pace, seconds: f64, wall: f64, work: f64) -> bool {
        for _ in 0..(seconds / BLOCK).round() as usize {
            if pace.alone() {
                pace.took(work, work, BLOCK);
            } else {
                pace.took(wall, work, BLOCK);
            }
        }
        pace.alone()
    }

    #[test]
    fn work_well_under_the_pools_worst_for_a_window_leaves_the_workers_asleep() {
        let mut pace = Pace::default();
        assert!(!pace.alone(), "starts with the workers");
        assert!(!after(&mut pace, WINDOW - BLOCK, 0.3, 0.1));
        assert!(after(&mut pace, BLOCK, 0.3, 0.1), "a window played");
    }

    #[test]
    fn work_near_the_pools_worst_keeps_the_workers() {
        let mut pace = Pace::default();
        // Waking costs a little, but the block alone would be about as
        // late as the pool's worst: no margin, so the pool.
        let wall = 0.3;
        let work = wall * BACK * GO * 1.01;
        assert!(!after(&mut pace, 10.0 * WINDOW, wall, work));
        // Just under the margin, once the window holds only that: alone.
        assert!(after(
            &mut pace,
            2.0 * WINDOW,
            wall,
            wall * BACK * GO * 0.99
        ));
    }

    #[test]
    fn the_worst_block_of_the_window_decides_not_the_usual_one() {
        let mut pace = Pace::default();
        // Light blocks, and one a second where every thread's work adds
        // up to more than the callback took: notes starting on four
        // threads at once.
        for _ in 0..(3.0 * WINDOW) as usize {
            assert!(!after(&mut pace, 1.0 - BLOCK, 0.1, 0.05));
            assert!(!after(&mut pace, BLOCK, 0.3, 0.6), "a spike in the window");
        }
    }

    #[test]
    fn a_spike_leaves_the_window_only_after_a_full_window() {
        let mut pace = Pace::default();
        assert!(!after(&mut pace, BLOCK, 0.3, 0.6));
        assert!(!after(&mut pace, WINDOW, 0.3, 0.05), "still in the window");
        assert!(after(&mut pace, WINDOW, 0.3, 0.05), "gone");
    }

    #[test]
    fn never_alone_above_the_cap_however_late_the_pool_was() {
        let mut pace = Pace::default();
        assert!(!after(&mut pace, 4.0 * WINDOW, 0.95, CAP * GO * 1.01));
        let mut pace = Pace::default();
        assert!(after(&mut pace, WINDOW, 0.95, CAP * GO * 0.99));
        assert!(after(&mut pace, 1.0, CAP, CAP), "up to the cap");
        assert!(!after(&mut pace, BLOCK, CAP * 1.01, CAP * 1.01), "past it");
    }

    #[test]
    fn one_block_alone_past_its_limit_brings_the_workers_back() {
        let mut pace = Pace::default();
        assert!(after(&mut pace, WINDOW, 0.4, 0.1));
        let limit = 0.4 * BACK;
        assert!(after(&mut pace, 1.0, limit, limit), "up to the limit");
        assert!(
            !after(&mut pace, BLOCK, limit * 1.01, limit * 1.01),
            "past it"
        );
    }

    /// A session whose window fits but whose blocks alone cross the
    /// limit is tried half as often each time, down to once in
    /// `PATIENCE` seconds.
    #[test]
    fn a_try_that_crosses_the_limit_doubles_the_wait() {
        let mut pace = Pace::default();
        let mut wait = WINDOW;
        while wait < PATIENCE {
            assert!(!after(&mut pace, wait - BLOCK, 0.4, 0.1));
            assert!(after(&mut pace, BLOCK, 0.4, 0.1), "tried after {wait}");
            assert!(!after(&mut pace, BLOCK, 0.39, 0.39), "over the limit alone");
            wait = (wait * 2.0).min(PATIENCE);
        }
        assert!(!after(&mut pace, PATIENCE - BLOCK, 0.4, 0.1));
        assert!(after(&mut pace, BLOCK, 0.4, 0.1), "the wait stops growing");
    }

    #[test]
    fn a_restart_goes_back_to_the_workers_a_fresh_window_and_the_first_wait() {
        let mut pace = Pace::default();
        assert!(after(&mut pace, WINDOW, 0.4, 0.1));
        assert!(!after(&mut pace, BLOCK, 0.9, 0.9));
        pace.restart();
        assert!(!pace.alone());
        assert!(!after(&mut pace, WINDOW - BLOCK, 0.4, 0.1));
        assert!(after(&mut pace, BLOCK, 0.4, 0.1));
    }
}
