//! Sample-offset events delivered to a processor inside one `process` call.

/// One event at a sample offset into the current block.
///
/// Events are delivered whole, sorted by `frame`, in the `process` call
/// whose block holds them. The engine splits a block only at a loop wrap;
/// events after the split arrive in the next block, offset from its start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Offset from the first frame of the block. Always `< frames`.
    pub frame: u32,
    /// What happened.
    pub kind: EventKind,
}

/// The kinds of event a processor can receive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// A note starts. `velocity` is 0..=1 at full precision (MIDI 2.0's
    /// 16 bits survive); `tuning` is semitones from `key` at the start
    /// (MIDI 2.0's pitch attribute, VST3 tuning), 0 for the key itself;
    /// `id` names the note for its [`NoteExpr`](EventKind::NoteExpr)
    /// and its note-off, [`NO_ID`] for a note no expression follows.
    NoteOn {
        channel: u8,
        key: u8,
        velocity: f32,
        tuning: f32,
        id: i32,
    },
    /// A note ends (`id` as its note-on's).
    NoteOff {
        channel: u8,
        key: u8,
        velocity: f32,
        id: i32,
    },
    /// One sounding note's expression moves: `kind` (a
    /// `stave_core::NoteExpressionKind` index, see [`note_expr`]) to
    /// `value`, in that kind's units. The note is `id`, sounding on
    /// `channel` and `key`.
    NoteExpr {
        id: i32,
        channel: u8,
        key: u8,
        kind: u8,
        value: f32,
    },
    /// A parameter changes, addressed by a precomputed index (never a name).
    Param { index: u32, value: f64 },
    /// A MIDI control change: controller `cc` (0..=127, see [`cc`]) moves
    /// to `value`, 0..=1 (MIDI's 0..=127 over 127).
    Cc { channel: u8, cc: u8, value: f32 },
    /// The channel's pitch bend, −1..=1 (0 at rest); the bend range is
    /// the instrument's.
    PitchBend { channel: u8, value: f32 },
    /// Channel pressure (channel aftertouch), 0..=1.
    Pressure { channel: u8, value: f32 },
    /// Every sounding note must stop (sent on stop, locate and loop wrap).
    ///
    /// It also resets expression on every channel, as DAWs do on stop:
    /// the sustain pedal (CC64) is released, so notes held by the pedal
    /// stop too, and pitch bend returns to centre. Every other controller,
    /// the mod wheel included, keeps its value. A receiver that forwards
    /// events to a plugin turns this into the note-offs, sustain-off and
    /// bend-centre messages it needs.
    AllNotesOff,
}

/// The id of a note nothing else names (no per-note expression follows
/// it): stave's and CLAP's "any".
pub const NO_ID: i32 = -1;

/// The per-note expression kinds a [`EventKind::NoteExpr`] carries, by
/// their `stave_core::NoteExpressionKind::index()` (the engine has no
/// stave dependency; the insert maps them back, and a test there pins
/// the numbers).
pub mod note_expr {
    /// Semitones from the note's pitch, unbounded; adds to channel bend.
    pub const PITCH: u8 = 0;
    /// 0..=1 (MPE's CC74, CLAP's and VST3's brightness).
    pub const TIMBRE: u8 = 1;
    /// 0..=1.
    pub const PRESSURE: u8 = 2;
}

/// Controller numbers of the MIDI 1.0 control changes the DAW records.
pub mod cc {
    /// Modulation wheel (CC1).
    pub const MOD_WHEEL: u8 = 1;
    /// Damper (sustain) pedal (CC64): down at `value >= 0.5`.
    pub const SUSTAIN: u8 = 64;
}

impl EventKind {
    /// Expression: a control change, pitch bend or channel pressure.
    pub fn is_expression(&self) -> bool {
        matches!(
            self,
            Self::Cc { .. } | Self::PitchBend { .. } | Self::Pressure { .. }
        )
    }
}

impl EventKind {
    /// A note-on with no tuning and no id: a plain key press.
    pub const fn note_on(channel: u8, key: u8, velocity: f32) -> Self {
        Self::NoteOn {
            channel,
            key,
            velocity,
            tuning: 0.0,
            id: NO_ID,
        }
    }

    /// A note-off of a note started with no id.
    pub const fn note_off(channel: u8, key: u8, velocity: f32) -> Self {
        Self::NoteOff {
            channel,
            key,
            velocity,
            id: NO_ID,
        }
    }
}

impl Event {
    /// An event of `kind` at `frame`.
    pub fn new(frame: u32, kind: EventKind) -> Self {
        Self { frame, kind }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_stay_small() {
        // Copied by value through every ring and block list.
        assert!(
            std::mem::size_of::<Event>() <= 24,
            "{}",
            std::mem::size_of::<Event>()
        );
    }

    #[test]
    fn expression_is_told_apart() {
        assert!(EventKind::Cc {
            channel: 0,
            cc: cc::SUSTAIN,
            value: 1.0
        }
        .is_expression());
        assert!(EventKind::PitchBend {
            channel: 0,
            value: -1.0
        }
        .is_expression());
        assert!(EventKind::Pressure {
            channel: 0,
            value: 0.5
        }
        .is_expression());
        assert!(!EventKind::AllNotesOff.is_expression());
        assert!(!EventKind::note_on(0, 60, 1.0).is_expression());
        assert!(
            !EventKind::NoteExpr {
                id: 3,
                channel: 0,
                key: 60,
                kind: note_expr::PITCH,
                value: 0.5
            }
            .is_expression(),
            "per-note expression is a note's, not a channel controller"
        );
    }
}
