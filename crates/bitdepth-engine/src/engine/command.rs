//! Messages from the UI-side handle to the audio side.

use crate::{Event, NodeId, Schedule};
use stave_harmony::HarmonyContext;

/// Transport changes, applied at the next block boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransportCommand {
    Play,
    /// Stop and send `AllNotesOff` to every node.
    Stop,
    /// Jump to a sample position and send `AllNotesOff` to every node.
    Locate(u64),
    /// Set tempo in BPM.
    Tempo(f64),
    /// Loop the region `[start, end)` in samples, or stop looping with
    /// `None`. An empty or inverted region (`start >= end`) is ignored and
    /// the current loop setting stays. Setting a loop never moves the
    /// playhead: from before `end`, playback wraps to `start` on reaching
    /// `end` (sending `AllNotesOff` at the wrap, as `Locate` does); from at
    /// or past `end`, it plays on.
    Loop(Option<(u64, u64)>),
}

/// One UI → audio message.
pub(crate) enum Command {
    Schedule(Box<Schedule>),
    Event {
        node: NodeId,
        event: Event,
    },
    Transport(TransportCommand),
    /// Replace the timeline's frame-sorted harmony lane.
    Harmony(Box<[(u64, HarmonyContext)]>),
}
