//! A byte-at-a-time MIDI 1.0 stream parser, one per source.
//!
//! Handles running status, note on with velocity 0 as note off, SysEx
//! (skipped, and allowed to span packets), and realtime bytes anywhere,
//! even inside another message (dropped without disturbing it). Never
//! allocates, so it runs on the system's MIDI read thread.

use crate::message::Kind;

/// Parser state carried between bytes and packets of one source.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Parser {
    /// The status the next data bytes belong to, 0 when none (after
    /// SysEx, a system common message, or before the first status).
    status: u8,
    data: [u8; 2],
    have: u8,
    in_sysex: bool,
}

impl Parser {
    /// Feeds one byte; calls `emit` when it completes a message.
    pub(crate) fn feed(&mut self, byte: u8, mut emit: impl FnMut(Kind)) {
        match byte {
            // Realtime: may appear anywhere; carries nothing the DAW uses yet.
            0xF8..=0xFF => {}
            0xF0 => {
                self.in_sysex = true;
                self.status = 0;
            }
            0xF7 => {
                self.in_sysex = false;
                self.status = 0;
            }
            0x80..=0xF6 => {
                self.in_sysex = false;
                self.status = byte;
                self.have = 0;
                if data_len(byte) == 0 {
                    self.complete(&mut emit);
                }
            }
            _ => {
                if self.in_sysex || self.status == 0 {
                    return;
                }
                self.data[self.have as usize] = byte;
                self.have += 1;
                if self.have == data_len(self.status) {
                    self.complete(&mut emit);
                }
            }
        }
    }

    fn complete(&mut self, emit: &mut impl FnMut(Kind)) {
        let (s, [d1, d2]) = (self.status, self.data);
        let n = data_len(s);
        self.have = 0;
        if s >= 0xF0 {
            // System common messages do not set running status.
            self.status = 0;
            if s == 0xF4 || s == 0xF5 {
                return; // undefined
            }
        }
        let ch = s & 0x0F;
        emit(match s & 0xF0 {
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
                status: s,
                data: [if n > 0 { d1 } else { 0 }, if n > 1 { d2 } else { 0 }],
            },
        });
    }
}

/// Data bytes following `status` (a channel or system common status).
fn data_len(status: u8) -> u8 {
    match status {
        0xC0..=0xDF | 0xF1 | 0xF3 => 1,
        0x80..=0xEF | 0xF2 => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<Kind> {
        let mut p = Parser::default();
        let mut out = Vec::new();
        for &b in bytes {
            p.feed(b, |k| out.push(k));
        }
        out
    }

    #[test]
    fn note_on_and_off() {
        assert_eq!(
            parse(&[0x91, 60, 100, 0x81, 60, 40]),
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
                }
            ]
        );
    }

    #[test]
    fn running_status() {
        assert_eq!(
            parse(&[0x90, 60, 100, 64, 90, 67, 80]),
            [
                Kind::NoteOn {
                    ch: 0,
                    key: 60,
                    vel: 100
                },
                Kind::NoteOn {
                    ch: 0,
                    key: 64,
                    vel: 90
                },
                Kind::NoteOn {
                    ch: 0,
                    key: 67,
                    vel: 80
                },
            ]
        );
        assert_eq!(
            parse(&[0xB3, 1, 10, 1, 20]),
            [
                Kind::Cc {
                    ch: 3,
                    cc: 1,
                    value: 10
                },
                Kind::Cc {
                    ch: 3,
                    cc: 1,
                    value: 20
                }
            ]
        );
    }

    #[test]
    fn note_on_velocity_zero_is_note_off() {
        assert_eq!(
            parse(&[0x92, 60, 100, 60, 0]),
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
    fn sysex_skipped_and_clears_running_status() {
        // Data after F7 has no status to belong to until a new one arrives.
        assert_eq!(
            parse(&[0x90, 60, 1, 0xF0, 0x7E, 60, 100, 0xF7, 61, 2, 0x80, 60, 0]),
            [
                Kind::NoteOn {
                    ch: 0,
                    key: 60,
                    vel: 1
                },
                Kind::NoteOff {
                    ch: 0,
                    key: 60,
                    vel: 0
                }
            ]
        );
    }

    #[test]
    fn sysex_spans_feeds_and_ends_on_any_status() {
        let mut p = Parser::default();
        let mut out = Vec::new();
        for b in [0xF0, 0x43, 0x10] {
            p.feed(b, |k| out.push(k));
        }
        for b in [0x4C, 0x00, 0x90, 60, 100] {
            p.feed(b, |k| out.push(k));
        }
        assert_eq!(
            out,
            [Kind::NoteOn {
                ch: 0,
                key: 60,
                vel: 100
            }]
        );
    }

    #[test]
    fn realtime_interleaved() {
        // Clock and active sensing inside a message, inside running
        // status, and inside SysEx change nothing.
        assert_eq!(
            parse(&[0x90, 0xF8, 60, 0xFE, 100, 0xF8, 62, 0xFA, 0, 0xF0, 1, 0xF8, 2, 0xF7]),
            [
                Kind::NoteOn {
                    ch: 0,
                    key: 60,
                    vel: 100
                },
                Kind::NoteOff {
                    ch: 0,
                    key: 62,
                    vel: 0
                }
            ]
        );
    }

    #[test]
    fn pitch_bend_range() {
        assert_eq!(
            parse(&[0xE5, 0, 0x40, 0, 0, 0x7F, 0x7F]),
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
            parse(&[0xC4, 7, 9, 0xF2, 1, 2, 5, 0xF6]),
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
            ]
        );
    }

    #[test]
    fn stray_data_and_truncated_message_dropped() {
        assert_eq!(
            parse(&[60, 100, 0x90, 60, 0xB0, 7, 99]),
            [Kind::Cc {
                ch: 0,
                cc: 7,
                value: 99
            }]
        );
    }
}
