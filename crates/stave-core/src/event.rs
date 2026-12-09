#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Event {
    /// Frame offset from the start of the block.
    pub frame: usize,
    pub kind: EventKind,
}

use crate::note_expression::{NoteExpressionEvent, NoteExpressionKind, NoteRef};

/// What an [`Event`] is. More kinds may come, so a match over it needs a
/// `_` arm (an event an instrument does not play is one it ignores).
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum EventKind {
    Note(NoteEvent),
    /// A channel controller moved: a control change, pitch bend or
    /// channel pressure, at its frame like a note.
    Expression(ExpressionEvent),
    /// One note's expression moved (see
    /// [`note_expression`](crate::note_expression)).
    NoteExpression(NoteExpressionEvent),
}

impl Event {
    /// `note`, `frame` frames into its block.
    pub fn note(frame: usize, note: NoteEvent) -> Self {
        Self {
            frame,
            kind: EventKind::Note(note),
        }
    }

    /// `expression`, `frame` frames into its block.
    pub fn expression(frame: usize, expression: ExpressionEvent) -> Self {
        Self {
            frame,
            kind: EventKind::Expression(expression),
        }
    }

    /// `kind` of the note(s) `note` names to `value`, `frame` frames into
    /// its block.
    pub fn note_expression(
        frame: usize,
        note: NoteRef,
        kind: NoteExpressionKind,
        value: f32,
    ) -> Self {
        Self {
            frame,
            kind: EventKind::NoteExpression(NoteExpressionEvent::new(note, kind, value)),
        }
    }

    /// From a MIDI 1.0 channel message at `frame`: a note (see
    /// [`NoteEvent::from_midi`]) or expression
    /// ([`ExpressionEvent::from_midi`]); anything else is no event.
    pub fn from_midi(frame: usize, status: u8, data1: u8, data2: u8) -> Option<Self> {
        let kind = match NoteEvent::from_midi(status, data1, data2) {
            Some(n) => EventKind::Note(n),
            None => EventKind::Expression(ExpressionEvent::from_midi(status, data1, data2)?),
        };
        Some(Self { frame, kind })
    }

    /// The note this event is, if it is one.
    pub fn as_note(&self) -> Option<&NoteEvent> {
        match &self.kind {
            EventKind::Note(n) => Some(n),
            EventKind::Expression(_) | EventKind::NoteExpression(_) => None,
        }
    }
}

/// A MIDI channel controller's new position: the one expression model
/// (CLAP's MIDI events, an Audio Unit's MIDI, and VST3's MIDI-mapped
/// parameters all arrive as this).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ExpressionEvent {
    /// MIDI channel, 0..=15.
    pub channel: i16,
    pub kind: ExpressionKind,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ExpressionKind {
    /// Control change `cc` (0..=127) to `value`, 0..=1 (`cc` 64 is the
    /// sustain pedal, down from 0.5; 1 the mod wheel).
    Cc { cc: u8, value: f64 },
    /// Pitch bend, −1..=1, 0 at rest.
    PitchBend(f64),
    /// Channel pressure (aftertouch), 0..=1.
    Pressure(f64),
}

impl ExpressionEvent {
    /// `kind` on channel 0.
    pub fn new(kind: ExpressionKind) -> Self {
        Self { channel: 0, kind }
    }

    /// From a MIDI 1.0 channel message (`status`, two data bytes): a
    /// control change, pitch bend or channel pressure; anything else is
    /// not expression.
    pub fn from_midi(status: u8, data1: u8, data2: u8) -> Option<Self> {
        let channel = i16::from(status & 0x0F);
        let seven = |v: u8| f64::from(v & 0x7F) / 127.0;
        let kind = match status & 0xF0 {
            0xB0 => ExpressionKind::Cc {
                cc: data1 & 0x7F,
                value: seven(data2),
            },
            0xE0 => {
                let v14 = i32::from(data1 & 0x7F) | i32::from(data2 & 0x7F) << 7;
                // 8192 is rest; the top (16383) is +1, the bottom −1.
                ExpressionKind::PitchBend(
                    (f64::from(v14 - 8192) / if v14 >= 8192 { 8191.0 } else { 8192.0 })
                        .clamp(-1.0, 1.0),
                )
            }
            0xD0 => ExpressionKind::Pressure(seven(data1)),
            _ => return None,
        };
        Some(Self { channel, kind })
    }

    /// As a MIDI 1.0 channel message (the inverse of
    /// [`from_midi`](Self::from_midi); pressure's second byte is 0).
    pub fn to_midi(&self) -> [u8; 3] {
        let ch = (self.channel.clamp(0, 15)) as u8;
        let seven = |v: f64| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
        match self.kind {
            ExpressionKind::Cc { cc, value } => [0xB0 | ch, cc & 0x7F, seven(value)],
            ExpressionKind::PitchBend(v) => {
                let v = v.clamp(-1.0, 1.0);
                let v14 = (8192.0 + v * if v >= 0.0 { 8191.0 } else { 8192.0 }).round() as u16;
                [0xE0 | ch, (v14 & 0x7F) as u8, (v14 >> 7) as u8]
            }
            ExpressionKind::Pressure(v) => [0xD0 | ch, seven(v), 0],
        }
    }
}

/// A note on, off or choke: the one note model, for plugins and for
/// every host and tool that drives them (stave-host converts to a
/// format's own events at the ABI).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NoteEvent {
    pub kind: NoteKind,
    /// 0..=127, or -1 for "no key" (use note_id instead)
    pub key: i16,
    pub channel: i16,
    /// 0..=1, exact to MIDI 2.0's 16 bits (v / 65535).
    pub velocity: f64,
    pub note_id: i32,
    /// Semitones from `key` the note starts at (on a note on; 0
    /// otherwise): MIDI 2.0's pitch 7.9 attribute, VST3's note-on
    /// tuning. Per-note [`Pitch`](NoteExpressionKind::Pitch) adds to it.
    pub tuning: f32,
}

impl NoteEvent {
    /// A note on of `key` at `velocity` (0–1), channel 0, no note id.
    pub fn on(key: i16, velocity: f64) -> Self {
        Self {
            kind: NoteKind::On,
            key,
            channel: 0,
            velocity,
            note_id: -1,
            tuning: 0.0,
        }
    }

    /// This note with host id `note_id`.
    pub fn with_id(self, note_id: i32) -> Self {
        Self { note_id, ..self }
    }

    /// This note on `channel`.
    pub fn with_channel(self, channel: i16) -> Self {
        Self { channel, ..self }
    }

    /// This note on, starting `tuning` semitones from its key.
    pub fn with_tuning(self, tuning: f32) -> Self {
        Self { tuning, ..self }
    }

    /// The note this event names.
    pub fn note_ref(&self) -> NoteRef {
        NoteRef {
            note_id: self.note_id,
            channel: self.channel,
            key: self.key,
        }
    }

    /// From a MIDI 1.0 channel message: note on (velocity 0 is off),
    /// note off, and all-sound-off / all-notes-off (CC 120, 123) as a
    /// choke of every note on the channel. Anything else is not a note.
    pub fn from_midi(status: u8, data1: u8, data2: u8) -> Option<Self> {
        let channel = i16::from(status & 0x0F);
        let (key, velocity) = (i16::from(data1 & 0x7F), f64::from(data2 & 0x7F) / 127.0);
        let kind = match status & 0xF0 {
            0x90 if data2 & 0x7F > 0 => NoteKind::On,
            0x90 | 0x80 => NoteKind::Off,
            0xB0 if matches!(data1, 120 | 123) => {
                return Some(Self {
                    kind: NoteKind::Choke,
                    key: -1,
                    channel,
                    velocity: 0.0,
                    note_id: -1,
                    tuning: 0.0,
                });
            }
            _ => return None,
        };
        Some(Self {
            kind,
            key,
            channel,
            velocity,
            note_id: -1,
            tuning: 0.0,
        })
    }

    /// A note off of `key` with release `velocity` (0–1), channel 0, no
    /// note id.
    pub fn off(key: i16, velocity: f64) -> Self {
        Self {
            kind: NoteKind::Off,
            ..Self::on(key, velocity)
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum NoteKind {
    On,
    Off,
    Choke,
}

/// The block's events, taken as their frames come due.
pub struct EventCursor<'a> {
    events: &'a [Event],
    next: usize,
}

impl<'a> EventCursor<'a> {
    pub fn new(events: &'a [Event]) -> Self {
        Self { events, next: 0 }
    }

    /// Events at or before `frame` not yet taken, in order (wrappers
    /// deliver them sorted by frame).
    pub fn due(&mut self, frame: usize) -> impl Iterator<Item = &'a Event> + '_ {
        core::iter::from_fn(move || {
            let event = self.events.get(self.next).filter(|e| e.frame <= frame)?;
            self.next += 1;
            Some(event)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(frame: usize, kind: NoteKind, key: i16) -> Event {
        Event {
            frame,
            kind: EventKind::Note(NoteEvent {
                kind,
                key,
                channel: 0,
                velocity: 0.5,
                note_id: -1,
                tuning: 0.0,
            }),
        }
    }

    #[test]
    fn an_event_stays_40_bytes() {
        // The wrappers keep 256 of them on the stack per block; per-note
        // expression fits beside the note without growing it.
        assert_eq!(core::mem::size_of::<Event>(), 40);
    }

    #[test]
    fn midi_channel_messages_become_notes() {
        let note = NoteEvent::from_midi;
        let on = note(0x91, 60, 127).unwrap();
        assert_eq!(
            (on.kind, on.key, on.channel, on.velocity),
            (NoteKind::On, 60, 1, 1.0)
        );
        assert_eq!(
            note(0x90, 60, 0).unwrap().kind,
            NoteKind::Off,
            "velocity 0 is an off"
        );
        assert_eq!(note(0x80, 61, 64).unwrap().kind, NoteKind::Off);
        assert_eq!(note(0xB0, 123, 0).unwrap().kind, NoteKind::Choke);
        assert_eq!(note(0xB0, 7, 100), None, "a volume CC is not a note");
        assert_eq!(note(0xE0, 0, 64), None, "pitch bend is not a note");
    }

    #[test]
    fn midi_channel_messages_become_expression() {
        let cc = ExpressionEvent::from_midi(0xB2, 64, 127).unwrap();
        assert_eq!(
            (cc.channel, cc.kind),
            (2, ExpressionKind::Cc { cc: 64, value: 1.0 })
        );
        let bend = |lsb, msb| match ExpressionEvent::from_midi(0xE0, lsb, msb).unwrap().kind {
            ExpressionKind::PitchBend(v) => v,
            k => panic!("{k:?}"),
        };
        assert_eq!((bend(0, 64), bend(127, 127), bend(0, 0)), (0.0, 1.0, -1.0));
        assert_eq!(
            ExpressionEvent::from_midi(0xD0, 127, 0).unwrap().kind,
            ExpressionKind::Pressure(1.0)
        );
        assert_eq!(
            ExpressionEvent::from_midi(0x90, 60, 100),
            None,
            "a note is not expression"
        );
        for bytes in [
            [0xB3, 64, 127],
            [0xE0, 0, 64],
            [0xE1, 127, 127],
            [0xE0, 0, 0],
            [0xD5, 90, 0],
        ] {
            assert_eq!(
                ExpressionEvent::from_midi(bytes[0], bytes[1], bytes[2])
                    .unwrap()
                    .to_midi(),
                bytes,
                "round trip"
            );
        }
        assert!(
            matches!(Event::from_midi(3, 0xB0, 123, 0).unwrap().kind, EventKind::Note(n) if n.kind == NoteKind::Choke),
            "all notes off is a choke, not a CC"
        );
        assert!(matches!(
            Event::from_midi(3, 0xB0, 1, 64).unwrap().kind,
            EventKind::Expression(_)
        ));
        assert_eq!(Event::from_midi(0, 0xF8, 0, 0), None, "a clock is no event");
    }

    #[test]
    fn events_come_due_at_their_frames_once_each() {
        let events = [
            note(0, NoteKind::On, 60),
            note(3, NoteKind::Off, 60),
            note(3, NoteKind::On, 62),
        ];
        let mut cursor = EventCursor::new(&events);
        let due: Vec<usize> = (0..6).map(|f| cursor.due(f).count()).collect();
        assert_eq!(due, [1, 0, 0, 2, 0, 0]);
    }
}
