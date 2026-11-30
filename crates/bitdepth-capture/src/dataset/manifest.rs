//! **Manifest** — `capture.json`, field for field.

use serde::{Deserialize, Serialize};

use crate::segment::Segment;

/// The format version this crate writes and reads.
pub const VERSION: u32 = 1;

/// Which kind of capture a folder holds.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Device,
    Ir,
}

/// Channel counts: `in` is what was sent (always 1), `out` the
/// hardware's return.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channels {
    #[serde(rename = "in")]
    pub input: u16,
    #[serde(rename = "out")]
    pub output: u16,
}

/// How trustworthy the capture is.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    /// The return's noise floor, dBFS (device: the silent segments;
    /// IR: the response's floor in `ir.wav`'s scale). −200 for digital
    /// silence.
    pub noise_floor_dbfs: f64,
    /// Error-to-signal ratio between two passes of the same material
    /// (device: `repeat_a` vs `repeat_b`; IR: consecutive sweeps): the
    /// floor no model can beat.
    pub repeat_esr: f64,
    /// The return clipped.
    pub clipped: bool,
    /// Clock drift between interface and device, ppm (accepted
    /// captures are within the analysis tolerance).
    pub drift_ppm: f64,
}

/// `capture.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub kind: Kind,
    pub sample_rate: u32,
    /// The hardware's name, as the user gave it.
    pub device: String,
    /// The signal id: `bitdepth-capture-v1` (device) or `ess-v1` (IR).
    pub signal: String,
    /// The signal's peak level as sent, dBFS.
    pub send_level_dbfs: f64,
    /// Frames removed from the raw recording's start to align
    /// `output.wav` with `input.wav` (the measured latency).
    pub round_trip_frames: usize,
    pub channels: Channels,
    pub segments: Vec<Segment>,
    pub quality: Quality,
}
