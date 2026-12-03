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

/// VST3's note expression, as plugins and hosts both read it: type ids
/// and each type's normalized mapping (ivstnoteexpression.h). VST3 has
/// no pressure type (it has poly pressure events), so pressure is the
/// first custom type.
pub mod vst3 {
    use super::NoteExpressionKind;

    pub const VOLUME: u32 = 0;
    pub const PAN: u32 = 1;
    pub const TUNING: u32 = 2;
    pub const VIBRATO: u32 = 3;
    pub const EXPRESSION: u32 = 4;
    pub const BRIGHTNESS: u32 = 5;
    /// `kCustomStart`: the type id a declared pressure is served as.
    pub const PRESSURE: u32 = 100_000;

    /// VST3's type id for `kind`.
    pub const fn type_id(kind: NoteExpressionKind) -> u32 {
        match kind {
            NoteExpressionKind::Volume => VOLUME,
            NoteExpressionKind::Pan => PAN,
            NoteExpressionKind::Pitch => TUNING,
            NoteExpressionKind::Vibrato => VIBRATO,
            NoteExpressionKind::Expression => EXPRESSION,
            NoteExpressionKind::Timbre => BRIGHTNESS,
            NoteExpressionKind::Pressure => PRESSURE,
        }
    }

    /// The stave kind VST3 type `id` is, if any.
    pub fn kind_of(id: u32) -> Option<NoteExpressionKind> {
        NoteExpressionKind::ALL
            .into_iter()
            .find(|&k| type_id(k) == id)
    }

    /// `value` (in the kind's units) as VST3's normalized value: volume's
    /// 0.25 is unity (×4), tuning is ±120 semitones about 0.5, the rest
    /// 0..=1 as they are.
    pub fn normalized(kind: NoteExpressionKind, value: f32) -> f64 {
        let v = f64::from(kind.clamp(value));
        match kind {
            NoteExpressionKind::Volume => v / 4.0,
            NoteExpressionKind::Pitch => (v / 240.0 + 0.5).clamp(0.0, 1.0),
            _ => v,
        }
    }

    /// VST3's normalized `value` in `kind`'s units (the inverse of
    /// [`normalized`]).
    pub fn plain(kind: NoteExpressionKind, value: f64) -> f32 {
        let n = value.clamp(0.0, 1.0);
        (match kind {
            NoteExpressionKind::Volume => 4.0 * n,
            NoteExpressionKind::Pitch => 240.0 * (n - 0.5),
            _ => n,
        }) as f32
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

    #[test]
    fn vst3_kinds_map_both_ways_as_the_sdk_defines_them() {
        for kind in NoteExpressionKind::ALL {
            assert_eq!(vst3::kind_of(vst3::type_id(kind)), Some(kind));
            for value in [0.0f32, 0.25, 0.5, 1.0] {
                let v = kind.clamp(value);
                assert!(
                    (vst3::plain(kind, vst3::normalized(kind, v)) - v).abs() < 1e-6,
                    "{kind:?} {v}"
                );
            }
        }
        // ivstnoteexpression.h: volume 0.25 = 0 dB; tuning
        // plain = 240 · (norm − 0.5).
        assert_eq!(vst3::normalized(NoteExpressionKind::Volume, 1.0), 0.25);
        assert_eq!(
            vst3::plain(NoteExpressionKind::Pitch, 0.5 + 12.0 / 240.0),
            12.0
        );
        assert_eq!(vst3::normalized(NoteExpressionKind::Pitch, -120.0), 0.0);
        assert_eq!(vst3::kind_of(6), None, "text is not a stave kind");
    }
}
