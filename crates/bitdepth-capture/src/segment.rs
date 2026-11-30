//! **Segment** — a named span of a capture signal and what it is for.

use serde::{Deserialize, Serialize};

/// What a span of the signal is for.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Material a model trains on.
    Train,
    /// Held-out material for judging a model (never trained on).
    Validation,
    /// Blips and silences: alignment, drift and noise-floor measurement.
    Calibration,
}

/// A named span `[start, start + len)` of the signal, in frames.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub name: String,
    pub start: usize,
    pub len: usize,
    pub role: Role,
}

impl Segment {
    /// The span as a range of frames.
    pub fn range(&self) -> core::ops::Range<usize> {
        self.start..self.start + self.len
    }
}
