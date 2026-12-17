//! The deadline governor: how close the device callbacks run to their
//! deadline, as a level with hysteresis.
//!
//! Each callback reports its load (render time / block period) and
//! whether a block missed its deadline. The governor keeps an EWMA of
//! the load (time constant [`Governor::TAU_S`]) and steps:
//!
//! - **up at once**, to the highest level any rule asks for (a miss is
//!   always [`Level::Smear`]): reacting late is what makes a glitch;
//! - **down one level at a time**, only after the load has stayed under
//!   that level's release threshold (its entry threshold less
//!   [`Governor::GAP`]) with no miss for [`Governor::RELEASE_S`]: a level
//!   that flickered with the load would be heard as the shedding
//!   switching in and out.
//!
//! Pure arithmetic: no clock, no allocation; the engine feeds it.

/// How hard the engine is degrading. Ordered: each level does what the
/// ones below it do, and more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum Level {
    /// Headroom: everything runs at full quality.
    #[default]
    Normal = 0,
    /// Headroom is getting tight: non-audio work (analysis taps,
    /// telemetry) is deferred; processors are told (`Processor::degrade`).
    Ease = 1,
    /// Close to the deadline: processors lower their quality where they
    /// can, and the callback thread stops taking long work early so it is
    /// always back on time.
    Shed = 2,
    /// Blocks are missing their deadline: the callback thread only
    /// orchestrates, and a block that is not ready in time is covered by
    /// a smear of the last good audio (the song waits for it).
    Smear = 3,
}

impl Level {
    /// Every level, in order.
    pub const ALL: [Level; 4] = [Level::Normal, Level::Ease, Level::Shed, Level::Smear];

    /// The level for `n` (anything above the top is the top).
    pub fn from_u8(n: u8) -> Level {
        Self::ALL[usize::from(n).min(Self::ALL.len() - 1)]
    }

    /// A short name for reports and the API.
    pub fn name(self) -> &'static str {
        match self {
            Level::Normal => "normal",
            Level::Ease => "ease",
            Level::Shed => "shed",
            Level::Smear => "smear",
        }
    }
}

/// See the module docs.
#[derive(Clone, Debug)]
pub struct Governor {
    level: Level,
    ewma: f64,
    /// Frames of calm (below the current level's release threshold).
    calm: u64,
    sample_rate: f64,
}

impl Governor {
    /// EWMA time constant, seconds.
    pub const TAU_S: f64 = 0.1;
    /// How long the load must stay calm before stepping down one level.
    pub const RELEASE_S: f64 = 0.5;
    /// Hysteresis between a level's entry and release thresholds.
    pub const GAP: f64 = 0.12;
    /// EWMA at which each level is entered (index = level; Smear is
    /// entered by a miss, or by a load this high).
    pub const ENTER_EWMA: [f64; 4] = [0.0, 0.55, 0.72, 0.95];
    /// A single callback this loaded enters the level at once.
    pub const ENTER_PEAK: [f64; 4] = [0.0, 0.80, 0.92, f64::INFINITY];

    /// A governor at [`Level::Normal`] for a device at `sample_rate`.
    pub fn new(sample_rate: f64) -> Self {
        Self {
            level: Level::Normal,
            ewma: 0.0,
            calm: 0,
            sample_rate: sample_rate.max(1.0),
        }
    }

    /// The current level.
    pub fn level(&self) -> Level {
        self.level
    }

    /// The smoothed load.
    pub fn ewma(&self) -> f64 {
        self.ewma
    }

    /// One callback of `frames` frames ran at `load` (render time /
    /// period; a block still unfinished counts what it has taken so
    /// far), and `missed` if a block was not ready by the deadline.
    /// Returns the new level.
    pub fn observe(&mut self, load: f64, missed: bool, frames: usize) -> Level {
        let load = if load.is_finite() { load.max(0.0) } else { 4.0 };
        let dt = frames as f64 / self.sample_rate;
        let alpha = 1.0 - (-dt / Self::TAU_S).exp();
        self.ewma += alpha * (load - self.ewma);

        let wanted = if missed {
            Level::Smear
        } else {
            Level::ALL
                .iter()
                .rev()
                .copied()
                .find(|l| {
                    let i = *l as usize;
                    self.ewma >= Self::ENTER_EWMA[i] || load >= Self::ENTER_PEAK[i]
                })
                .unwrap_or(Level::Normal)
        };
        if wanted > self.level {
            self.level = wanted;
            self.calm = 0;
            return self.level;
        }
        if self.level == Level::Normal {
            return self.level;
        }
        let i = self.level as usize;
        let calm = !missed
            && self.ewma < Self::ENTER_EWMA[i] - Self::GAP
            && load < Self::ENTER_PEAK[i].min(1.0) - Self::GAP;
        if calm {
            self.calm += frames as u64;
            if self.calm as f64 >= Self::RELEASE_S * self.sample_rate {
                self.level = Level::from_u8(self.level as u8 - 1);
                self.calm = 0;
            }
        } else {
            self.calm = 0;
        }
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 128;

    /// Callbacks for `seconds` at `load`; the levels seen, in order, once each.
    fn run(g: &mut Governor, load: f64, seconds: f64) -> Vec<Level> {
        let mut seen = Vec::new();
        for _ in 0..(seconds * RATE / BLOCK as f64) as usize {
            let l = g.observe(load, false, BLOCK);
            if seen.last() != Some(&l) {
                seen.push(l);
            }
        }
        seen
    }

    #[test]
    fn light_load_stays_normal() {
        let mut g = Governor::new(RATE);
        assert_eq!(run(&mut g, 0.3, 5.0), [Level::Normal]);
    }

    #[test]
    fn a_miss_jumps_straight_to_smear_and_recovery_steps_down_one_level_at_a_time() {
        let mut g = Governor::new(RATE);
        run(&mut g, 0.3, 1.0);
        assert_eq!(g.observe(0.9, true, BLOCK), Level::Smear);
        let down = run(&mut g, 0.2, 5.0);
        assert_eq!(
            down,
            [Level::Smear, Level::Shed, Level::Ease, Level::Normal],
            "steps down through every level"
        );
    }

    #[test]
    fn each_step_down_waits_for_the_release_time() {
        let mut g = Governor::new(RATE);
        g.observe(1.0, true, BLOCK);
        let blocks = |s: f64| (s * RATE / BLOCK as f64) as usize;
        // The EWMA needs a little while to fall below the release
        // threshold, then the release time runs: never sooner.
        let mut first_step = None;
        for b in 0..blocks(3.0) {
            if g.observe(0.1, false, BLOCK) != Level::Smear {
                first_step = Some(b);
                break;
            }
        }
        let b = first_step.expect("steps down");
        assert!(b >= blocks(Governor::RELEASE_S), "stepped after {b} blocks");
        assert!(
            b <= blocks(Governor::RELEASE_S + 0.5),
            "stepped after {b} blocks"
        );
    }

    #[test]
    fn a_load_between_entry_and_release_holds_the_level() {
        let mut g = Governor::new(RATE);
        run(&mut g, 0.8, 1.0);
        assert_eq!(g.level(), Level::Shed);
        // 0.65 is under Shed's entry (0.72) but above its release (0.60).
        assert_eq!(run(&mut g, 0.65, 5.0), [Level::Shed]);
        // Under the release threshold it steps down to Ease and holds
        // there (0.5 is above Ease's release, 0.43).
        assert_eq!(run(&mut g, 0.5, 5.0), [Level::Shed, Level::Ease]);
    }

    #[test]
    fn rising_load_climbs_through_the_levels_and_a_single_spike_enters_at_once() {
        let mut g = Governor::new(RATE);
        assert_eq!(run(&mut g, 0.6, 1.0), [Level::Normal, Level::Ease]);
        assert_eq!(run(&mut g, 0.75, 1.0), [Level::Ease, Level::Shed]);
        let mut g = Governor::new(RATE);
        assert_eq!(g.observe(0.95, false, BLOCK), Level::Shed);
    }

    #[test]
    fn a_calm_stretch_broken_by_a_spike_starts_the_release_again() {
        let mut g = Governor::new(RATE);
        g.observe(1.0, true, BLOCK);
        run(&mut g, 0.1, Governor::RELEASE_S * 0.8);
        assert_eq!(g.observe(0.1, true, BLOCK), Level::Smear);
        // A fresh release from here: still smearing a little later.
        assert_eq!(run(&mut g, 0.1, Governor::RELEASE_S * 0.8), [Level::Smear]);
    }

    #[test]
    fn nonsense_loads_count_as_overloaded() {
        let mut g = Governor::new(RATE);
        for _ in 0..200 {
            g.observe(f64::NAN, false, BLOCK);
        }
        assert!(g.level() >= Level::Shed);
    }
}
