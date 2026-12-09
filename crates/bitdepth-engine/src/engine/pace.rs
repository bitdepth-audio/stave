//! When a parallel engine runs a block on the calling thread alone.
//!
//! Waking the pool costs the callback a kernel call and the workers a
//! trip through the scheduler: more than the whole block of a light
//! session, which then takes longer on four threads than on one. So the
//! engine watches what its blocks cost and keeps the workers asleep
//! while one thread has the block done in half the period.

/// The workers are left asleep when the time every thread spent on a
/// block adds up to at most this much of the period: one thread alone
/// needs no more than that sum, so the block it runs fits with a third
/// of the period to spare, whatever the workers were contributing.
const FITS: f64 = 2.0 / 3.0;
/// Alone, a block that took more than this much of the period brings the
/// workers back: half, so a block can double and still be on time.
const HEAVY: f64 = 0.5;
/// Calls in a row that fit before the workers are first left asleep.
const SETTLED: u32 = 16;
/// The most calls that wait grows to. It doubles each time a block run
/// alone turned out heavy, so a session near the line is tried rarely.
const PATIENCE: u32 = 4096;

/// Whether the next block runs on the calling thread alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pace {
    alone: bool,
    /// Calls in a row that fit, while running with the workers.
    fit: u32,
    /// How many of them it takes.
    wait: u32,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            alone: false,
            fit: 0,
            wait: SETTLED,
        }
    }
}

impl Pace {
    /// Whether the next block runs without the workers.
    #[inline]
    pub(crate) fn alone(self) -> bool {
        self.alone
    }

    /// Back to the workers, the safe side: after a graph change or a
    /// transport command, when what a block costs may have changed (every
    /// sleeping node wakes when playback starts).
    pub(crate) fn restart(&mut self) {
        *self = Self::default();
    }

    /// Take one callback's cost. `wall` is the callback's time and `work`
    /// the time every thread spent on it, added up (what one thread
    /// would have needed, at most), both as fractions of the period.
    pub(crate) fn took(&mut self, wall: f64, work: f64) {
        if self.alone {
            if wall > HEAVY {
                self.alone = false;
                self.fit = 0;
                self.wait = (self.wait * 2).min(PATIENCE);
            }
        } else if work <= FITS {
            self.fit += 1;
            self.alone = self.fit >= self.wait;
        } else {
            self.fit = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Pace, PATIENCE, SETTLED};

    fn after(pace: &mut Pace, calls: u32, wall: f64, work: f64) -> bool {
        for _ in 0..calls {
            pace.took(wall, work);
        }
        pace.alone()
    }

    #[test]
    fn blocks_that_fit_leave_the_workers_asleep_and_a_heavy_one_wakes_them() {
        let mut pace = Pace::default();
        assert!(!pace.alone(), "starts with the workers");
        assert!(!after(&mut pace, SETTLED - 1, 0.1, 0.6));
        assert!(after(&mut pace, 1, 0.1, 0.6), "settled");
        // Alone, only the callback's own time counts, up to half.
        assert!(after(&mut pace, 100, 0.5, 0.5));
        assert!(!after(&mut pace, 1, 0.51, 0.51), "one heavy block");
    }

    #[test]
    fn one_block_that_does_not_fit_starts_the_count_again() {
        let mut pace = Pace::default();
        assert!(!after(&mut pace, SETTLED - 1, 0.05, 0.2));
        // Quick on the clock, but the threads' work adds up past two thirds.
        assert!(!after(&mut pace, 1, 0.05, 0.67));
        assert!(!after(&mut pace, SETTLED - 1, 0.05, 0.2));
        assert!(after(&mut pace, 1, 0.05, 0.2));
    }

    /// A session whose work fits but whose block alone is heavy is tried
    /// half as often each time, down to once in `PATIENCE` calls.
    #[test]
    fn a_try_that_turns_out_heavy_doubles_the_wait() {
        let mut pace = Pace::default();
        let mut wait = SETTLED;
        for _ in 0..12 {
            assert!(!after(&mut pace, wait - 1, 0.2, 0.6));
            assert!(after(&mut pace, 1, 0.2, 0.6), "tried after {wait}");
            assert!(!after(&mut pace, 1, 0.6, 0.6), "heavy alone");
            wait = (wait * 2).min(PATIENCE);
        }
        assert_eq!(wait, PATIENCE);
    }

    #[test]
    fn a_restart_goes_back_to_the_workers_and_the_first_wait() {
        let mut pace = Pace::default();
        assert!(after(&mut pace, SETTLED, 0.01, 0.01));
        assert!(!after(&mut pace, 1, 0.9, 0.9));
        pace.restart();
        assert!(!pace.alone());
        assert!(!after(&mut pace, SETTLED - 1, 0.01, 0.01));
        assert!(after(&mut pace, 1, 0.01, 0.01));
    }
}
