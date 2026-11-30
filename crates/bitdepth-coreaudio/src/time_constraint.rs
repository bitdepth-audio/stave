//! Mach `THREAD_TIME_CONSTRAINT_POLICY` parameters, as ratios of the IO
//! period so one value tunes every buffer size.
//!
//! # Why Ardour's numbers are the default
//!
//! Two shapes are in common use:
//! - **Ardour**: computation 0.90, constraint 0.95 of the period.
//! - **Mozilla `audio_thread_priority`**: computation 0.5, constraint 1.0.
//!
//! Bitdepth's workers run graph clusters inside the device cycle and, at
//! 64 frames, may legitimately need most of the period. `computation` is
//! the CPU budget XNU expects per period; a preemptible time-constraint
//! thread that runs past it can be preempted mid-block, so Mozilla's half
//! period (sized for one light callback in a browser) under-states a busy
//! DAW worker. A constraint just short of the period asks for the work to
//! finish before the next IO deadline rather than exactly on it. Ardour
//! ships these values on the same workgroup-joined pattern. Both presets
//! are exported; [`TimeConstraint`] fields are public for measurement.

/// XNU rejects computation below ~50 us and clamps above 50 ms.
pub const MIN_COMPUTATION_NS: f64 = 50_000.0;
pub const MAX_COMPUTATION_NS: f64 = 50_000_000.0;

/// Ratios of the IO period.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeConstraint {
    /// Expected CPU time per period, 0 < computation <= constraint.
    pub computation: f64,
    /// Deadline from period start, constraint <= 1.
    pub constraint: f64,
    pub preemptible: bool,
}

impl TimeConstraint {
    pub const ARDOUR: Self = Self {
        computation: 0.90,
        constraint: 0.95,
        preemptible: true,
    };
    pub const MOZILLA: Self = Self {
        computation: 0.50,
        constraint: 1.00,
        preemptible: true,
    };

    /// The policy in `mach_absolute_time` units for a period of
    /// `period_frames` at `sample_rate`, given `mach_timebase_info`.
    pub fn mach_values(
        &self,
        period_frames: u32,
        sample_rate: f64,
        timebase: (u32, u32),
    ) -> Result<MachPolicy, String> {
        if sample_rate.is_nan() || sample_rate <= 0.0 || period_frames == 0 {
            return Err(format!("period {period_frames} frames at {sample_rate} Hz"));
        }
        let ok = |r: f64| r > 0.0 && r <= 1.0;
        if !ok(self.computation) || !ok(self.constraint) || self.computation > self.constraint {
            return Err(format!(
                "need 0 < computation ({}) <= constraint ({}) <= 1",
                self.computation, self.constraint
            ));
        }
        let period_ns = period_frames as f64 * 1e9 / sample_rate;
        let computation_ns =
            (period_ns * self.computation).clamp(MIN_COMPUTATION_NS, MAX_COMPUTATION_NS);
        let constraint_ns = (period_ns * self.constraint).max(computation_ns);
        let (numer, denom) = timebase;
        let abs = |ns: f64| (ns * denom as f64 / numer as f64).round() as u32;
        Ok(MachPolicy {
            period: abs(period_ns),
            computation: abs(computation_ns),
            constraint: abs(constraint_ns),
            preemptible: self.preemptible,
        })
    }
}

impl Default for TimeConstraint {
    fn default() -> Self {
        Self::ARDOUR
    }
}

/// `thread_time_constraint_policy_data_t` values in absolute-time units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachPolicy {
    pub period: u32,
    pub computation: u32,
    pub constraint: u32,
    pub preemptible: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPLE_SILICON: (u32, u32) = (125, 3); // 1 tick = 41.67 ns
    const NANOS: (u32, u32) = (1, 1);

    #[test]
    fn ardour_at_64_frames() {
        let p = TimeConstraint::ARDOUR
            .mach_values(64, 48000.0, NANOS)
            .unwrap();
        assert_eq!(p.period, 1_333_333);
        assert_eq!(p.computation, 1_200_000);
        assert_eq!(p.constraint, 1_266_667);
        let t = TimeConstraint::ARDOUR
            .mach_values(64, 48000.0, APPLE_SILICON)
            .unwrap();
        assert_eq!(t.period, 32_000);
    }

    #[test]
    fn mozilla_shape() {
        let p = TimeConstraint::MOZILLA
            .mach_values(512, 48000.0, NANOS)
            .unwrap();
        assert_eq!(p.constraint, p.period);
        assert_eq!(p.computation, p.period / 2);
    }

    #[test]
    fn computation_floor_keeps_constraint_above() {
        let tc = TimeConstraint {
            computation: 0.01,
            constraint: 0.02,
            preemptible: true,
        };
        let p = tc.mach_values(16, 192000.0, NANOS).unwrap();
        assert_eq!(p.computation, 50_000);
        assert!(p.constraint >= p.computation);
    }

    #[test]
    fn rejects_nonsense() {
        let bad = TimeConstraint {
            computation: 0.9,
            constraint: 0.5,
            preemptible: true,
        };
        assert!(bad.mach_values(64, 48000.0, NANOS).is_err());
        assert!(TimeConstraint::ARDOUR
            .mach_values(0, 48000.0, NANOS)
            .is_err());
        assert!(TimeConstraint::ARDOUR
            .mach_values(64, f64::NAN, NANOS)
            .is_err());
    }
}
