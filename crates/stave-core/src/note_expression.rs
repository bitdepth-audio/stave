//! Per-note expression: one note's pitch, timbre, pressure (and CLAP's
//! other note expressions) moving while it sounds. The model every
//! format's per-note input becomes — CLAP note expressions, VST3 note
//! expression, MIDI 2.0 per-note messages, and MPE through
//! [`mpe::Decoder`](crate::mpe::Decoder) — and what stave-host sends
//! back out in each plugin's own dialect.
//!
//! A note is named the CLAP way, by [`NoteRef`]: its note id, channel
//! and key, each −1 for "any". Per-note pitch adds to the channel's
//! bend (MPE's master/member rule): a voice sounds at
//! `key + NoteEvent::tuning + Pitch + channel bend` semitones.

pub use stave_dsp::{NoteExpressionKind, NoteExpressions};

/// The note (or notes) an event names: CLAP's note id, channel and key
/// without the port (stave declares one note port). −1 in a field
/// matches any; a note id ≥ 0 alone names the exact note.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct NoteRef {
    pub note_id: i32,
    pub channel: i16,
    pub key: i16,
}

impl NoteRef {
    /// Every note.
    pub const ANY: Self = Self {
        note_id: -1,
        channel: -1,
        key: -1,
    };

    /// The note with host id `note_id`.
    pub const fn id(note_id: i32) -> Self {
        Self {
            note_id,
            ..Self::ANY
        }
    }

    /// Every note of `key` on `channel` (either −1 for any).
    pub const fn key(channel: i16, key: i16) -> Self {
        Self {
            note_id: -1,
            channel,
            key,
        }
    }

    /// Whether this names the note with id `note_id`, `channel`, `key`
    /// (the voice rack's rule: an id names the exact note; without one
    /// the key and channel match, −1 matching any).
    pub fn matches(&self, note_id: i32, channel: i16, key: i16) -> bool {
        if self.note_id >= 0 {
            self.note_id == note_id
        } else {
            (self.key == -1 || self.key == key) && (self.channel == -1 || self.channel == channel)
        }
    }
}

/// One note's expression moved: `kind` to `value`, in the kind's units
/// (see [`NoteExpressionKind`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NoteExpressionEvent {
    pub note: NoteRef,
    pub kind: NoteExpressionKind,
    pub value: f32,
}

impl NoteExpressionEvent {
    pub const fn new(note: NoteRef, kind: NoteExpressionKind, value: f32) -> Self {
        Self { note, kind, value }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_names_one_note_and_wildcards_match_any() {
        assert!(NoteRef::id(7).matches(7, 3, 60));
        assert!(
            !NoteRef::id(7).matches(8, 3, 60),
            "another id is another note, same key or not"
        );
        assert!(NoteRef::key(3, 60).matches(9, 3, 60));
        assert!(!NoteRef::key(3, 60).matches(9, 4, 60));
        assert!(NoteRef::key(-1, 60).matches(9, 4, 60));
        assert!(NoteRef::key(4, -1).matches(9, 4, 12));
        assert!(NoteRef::ANY.matches(-1, 0, 0));
    }

    #[test]
    fn kinds_hold_their_ranges() {
        use NoteExpressionKind::*;
        assert_eq!(Pitch.clamp(-300.0), -300.0, "pitch is unbounded");
        assert_eq!(
            (Timbre.clamp(2.0), Pressure.clamp(-1.0), Volume.clamp(9.0)),
            (1.0, 0.0, 4.0)
        );
        assert_eq!((Volume.rest(), Pan.rest(), Pitch.rest()), (1.0, 0.5, 0.0));
        assert_eq!(Pan.clamp(f32::NAN), 0.5, "a NaN is rest");
    }
}
