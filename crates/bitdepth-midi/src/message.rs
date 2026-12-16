//! A decoded MIDI 1.0 message with its source and arrival time.
//!
//! `stave-midi` delivers a message as its bytes; [`Kind::from_raw`]
//! reads them as what the DAW acts on.

/// One channel or system message from a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    /// The source's [`crate::Source::id`].
    pub source: u32,
    /// Host time in [`crate::host_now`]'s ticks. macOS: the packet's
    /// timestamp, or the time the read callback ran when the sender left
    /// it zero. Windows: the driver's millisecond timestamp. Linux: the
    /// time the read thread took the event. Convert with
    /// [`crate::host_to_nanos`].
    pub time: u64,
    /// What the message says.
    pub kind: Kind,
}

/// The message itself. Channels are 0–15; data values are 0–127.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Note on with velocity 1–127.
    NoteOn { ch: u8, key: u8, vel: u8 },
    /// Note off; a note on with velocity 0 also arrives as this, with `vel` 0.
    NoteOff { ch: u8, key: u8, vel: u8 },
    /// Control change.
    Cc { ch: u8, cc: u8, value: u8 },
    /// Pitch bend, −8192 to 8191, 0 at rest.
    PitchBend { ch: u8, value: i16 },
    /// Any other complete channel or system common message: poly and
    /// channel pressure, program change, MTC quarter frame, song
    /// position, song select, tune request. Unused data bytes are 0.
    Other { status: u8, data: [u8; 2] },
}

impl Kind {
    /// The message in `raw`: a status byte and its data bytes, unused
    /// ones 0, as `stave_midi::Input` delivers a complete channel or
    /// system common message.
    pub fn from_raw(raw: [u8; 3]) -> Kind {
        let [status, d1, d2] = raw;
        let ch = status & 0x0F;
        match status & 0xF0 {
            0x80 => Kind::NoteOff {
                ch,
                key: d1,
                vel: d2,
            },
            0x90 if d2 == 0 => Kind::NoteOff {
                ch,
                key: d1,
                vel: 0,
            },
            0x90 => Kind::NoteOn {
                ch,
                key: d1,
                vel: d2,
            },
            0xB0 => Kind::Cc {
                ch,
                cc: d1,
                value: d2,
            },
            0xE0 => Kind::PitchBend {
                ch,
                value: ((d2 as i16) << 7 | d1 as i16) - 8192,
            },
            _ => Kind::Other {
                status,
                data: [d1, d2],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The raw messages are what stave-midi's parser tests show it
    // emitting for the byte streams this crate's parser tests used
    // (when the parser decoded to `Kind` itself); the kinds are what
    // those tests expected.

    #[test]
    fn notes() {
        assert_eq!(
            [[0x91, 60, 100], [0x81, 60, 40], [0x90, 64, 90]].map(Kind::from_raw),
            [
                Kind::NoteOn {
                    ch: 1,
                    key: 60,
                    vel: 100
                },
                Kind::NoteOff {
                    ch: 1,
                    key: 60,
                    vel: 40
                },
                Kind::NoteOn {
                    ch: 0,
                    key: 64,
                    vel: 90
                },
            ]
        );
    }

    #[test]
    fn note_on_velocity_zero_is_note_off() {
        assert_eq!(
            [[0x92, 60, 100], [0x92, 60, 0]].map(Kind::from_raw),
            [
                Kind::NoteOn {
                    ch: 2,
                    key: 60,
                    vel: 100
                },
                Kind::NoteOff {
                    ch: 2,
                    key: 60,
                    vel: 0
                }
            ]
        );
    }

    #[test]
    fn control_change() {
        assert_eq!(
            [[0xB3, 1, 10], [0xB0, 7, 99]].map(Kind::from_raw),
            [
                Kind::Cc {
                    ch: 3,
                    cc: 1,
                    value: 10
                },
                Kind::Cc {
                    ch: 0,
                    cc: 7,
                    value: 99
                }
            ]
        );
    }

    #[test]
    fn pitch_bend_range() {
        assert_eq!(
            [[0xE5, 0, 0x40], [0xE5, 0, 0], [0xE5, 0x7F, 0x7F]].map(Kind::from_raw),
            [
                Kind::PitchBend { ch: 5, value: 0 },
                Kind::PitchBend {
                    ch: 5,
                    value: -8192
                },
                Kind::PitchBend { ch: 5, value: 8191 },
            ]
        );
    }

    #[test]
    fn other_messages() {
        assert_eq!(
            [
                [0xC4, 7, 0],
                [0xC4, 9, 0],
                [0xF2, 1, 2],
                [0xF6, 0, 0],
                [0xA2, 60, 50]
            ]
            .map(Kind::from_raw),
            [
                Kind::Other {
                    status: 0xC4,
                    data: [7, 0]
                },
                Kind::Other {
                    status: 0xC4,
                    data: [9, 0]
                },
                Kind::Other {
                    status: 0xF2,
                    data: [1, 2]
                },
                Kind::Other {
                    status: 0xF6,
                    data: [0, 0]
                },
                Kind::Other {
                    status: 0xA2,
                    data: [60, 50]
                },
            ]
        );
    }
}
