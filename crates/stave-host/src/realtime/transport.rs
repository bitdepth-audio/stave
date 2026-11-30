//! The song position and tempo a block starts at.

/// Where the engine's transport is at a block's first frame. Formats
/// translate it to their own (VST3 `ProcessContext`, CLAP
/// `clap_event_transport`); a block without one gets a free-running
/// default (VST3) or none at all (CLAP).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TransportInfo {
    pub playing: bool,
    pub tempo_bpm: f64,
    /// Numerator, denominator.
    pub time_sig: (u16, u16),
    /// Song position in samples (the timeline's own frame count).
    pub position_frames: i64,
    /// Song position in quarter notes.
    pub position_beats: f64,
    /// Where the current bar started, in quarter notes.
    pub bar_start_beats: f64,
    /// Bars before this one (0-based).
    pub bar_number: i32,
}

impl Default for TransportInfo {
    fn default() -> Self {
        Self {
            playing: false,
            tempo_bpm: 120.0,
            time_sig: (4, 4),
            position_frames: 0,
            position_beats: 0.0,
            bar_start_beats: 0.0,
            bar_number: 0,
        }
    }
}
