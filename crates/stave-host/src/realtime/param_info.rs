//! A parameter's fixed facts, read once when a plugin is split.

use crate::param::{Param, ParamFlags, ParamId};

/// One parameter of a split plugin: everything about it that does not
/// move while it runs. Its position in
/// [`Controller::params`](super::Controller::params) is the `index`
/// every [`ParamChange`](super::ParamChange) uses.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    /// The format's forever id (VST3 `ParamID`, CLAP `clap_id`, AU
    /// `AudioUnitParameterID`, a stage's position).
    pub id: ParamId,
    /// Full title; stave titles are group-prefixed ("Delay · dry").
    pub name: String,
    pub group: String,
    /// The unit's label ("dB"); empty for a bare number.
    pub unit: String,
    /// Plain value at normalized 0 and 1.
    pub min: f64,
    pub max: f64,
    /// Plain default.
    pub default: f64,
    /// Discrete positions; 0 = continuous.
    pub step_count: u32,
    /// One label per position, when the plugin names them.
    pub step_names: Vec<String>,
    pub flags: ParamFlags,
    /// Output only (a meter): never send it a change.
    pub read_only: bool,
    /// Selects a program (preset).
    pub program: bool,
}

impl From<Param> for ParamInfo {
    fn from(p: Param) -> Self {
        Self {
            id: p.id,
            name: p.name,
            group: p.group,
            unit: p.unit,
            min: p.min,
            max: p.max,
            default: p.default,
            step_count: p.step_count,
            step_names: p.step_names,
            flags: p.flags,
            read_only: p.read_only,
            program: p.program,
        }
    }
}

impl ParamInfo {
    /// `plain` as a position across `min..=max` (clamped), the mapping
    /// CLAP, Audio Units and stages share.
    pub fn linear_normalized(&self, plain: f64) -> f64 {
        let span = self.max - self.min;
        if span > 0.0 && span.is_finite() {
            ((plain - self.min) / span).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The plain value at linear position `normalized`, snapped to a
    /// step for a discrete param.
    pub fn linear_plain(&self, normalized: f64) -> f64 {
        let n = normalized.clamp(0.0, 1.0);
        let v = self.min + (self.max - self.min) * n;
        if self.step_count > 1 {
            let last = f64::from(self.step_count - 1);
            self.min + (self.max - self.min) * (n * last).round() / last
        } else {
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::test_param;

    #[test]
    fn linear_mapping_round_trips_and_snaps_steps() {
        let mut p = ParamInfo::from(test_param("g", -24.0, 24.0));
        assert_eq!(p.linear_plain(0.5), 0.0);
        assert_eq!(p.linear_normalized(12.0), 0.75);
        assert_eq!(p.linear_normalized(99.0), 1.0);
        p.step_count = 3;
        assert_eq!(p.linear_plain(0.3), 0.0, "nearest of -24, 0, 24");
    }
}
