//! A byte-at-a-time MIDI 1.0 stream parser, one per source.
//!
//! Handles running status, SysEx (skipped, and allowed to span
//! packets), and realtime bytes anywhere, even inside another message
//! (dropped without disturbing it). Never allocates, so it runs on the
//! system's MIDI read thread.
//!
//! A message comes out as [`crate::Input::open`] delivers it: the
//! status byte and its data bytes as sent, unused data bytes 0.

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
    pub(crate) fn feed(&mut self, byte: u8, mut emit: impl FnMut([u8; 3])) {
        match byte {
            // Realtime: may appear anywhere; not delivered.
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

    fn complete(&mut self, emit: &mut impl FnMut([u8; 3])) {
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
        emit([s, if n > 0 { d1 } else { 0 }, if n > 1 { d2 } else { 0 }]);
    }
}

/// The first message in `bytes`, read with no state before it: for a
/// system that hands over one whole message at a time (a WinMM word, a
/// UMP packet's bytes). A one-byte message's unused data byte is not a
/// second message under running status; realtime, undefined and data
/// bytes with no status are `None`.
pub(crate) fn first(bytes: [u8; 3]) -> Option<[u8; 3]> {
    let mut parser = Parser::default();
    let mut message = None;
    for byte in bytes {
        if message.is_none() {
            parser.feed(byte, |m| message = Some(m));
        }
    }
    message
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

    fn parse(bytes: &[u8]) -> Vec<[u8; 3]> {
        let mut p = Parser::default();
        let mut out = Vec::new();
        for &b in bytes {
            p.feed(b, |m| out.push(m));
        }
        out
    }

    #[test]
    fn note_on_and_off() {
        assert_eq!(
            parse(&[0x91, 60, 100, 0x81, 60, 40]),
            [[0x91, 60, 100], [0x81, 60, 40]]
        );
    }

    #[test]
    fn running_status() {
        assert_eq!(
            parse(&[0x90, 60, 100, 64, 90, 67, 80]),
            [[0x90, 60, 100], [0x90, 64, 90], [0x90, 67, 80]]
        );
        assert_eq!(parse(&[0xB3, 1, 10, 1, 20]), [[0xB3, 1, 10], [0xB3, 1, 20]]);
    }

    #[test]
    fn note_on_velocity_zero_is_passed_as_sent() {
        assert_eq!(
            parse(&[0x92, 60, 100, 60, 0]),
            [[0x92, 60, 100], [0x92, 60, 0]]
        );
    }

    #[test]
    fn sysex_skipped_and_clears_running_status() {
        // Data after F7 has no status to belong to until a new one arrives.
        assert_eq!(
            parse(&[0x90, 60, 1, 0xF0, 0x7E, 60, 100, 0xF7, 61, 2, 0x80, 60, 0]),
            [[0x90, 60, 1], [0x80, 60, 0]]
        );
        assert_eq!(
            parse(&[1, 2, 0xF0, 0x7E, 0x01, 0xF7, 5, 0xC1, 7]),
            [[0xC1, 7, 0]]
        );
    }

    #[test]
    fn sysex_spans_feeds_and_ends_on_any_status() {
        let mut p = Parser::default();
        let mut out = Vec::new();
        for b in [0xF0, 0x43, 0x10] {
            p.feed(b, |m| out.push(m));
        }
        for b in [0x4C, 0x00, 0x90, 60, 100] {
            p.feed(b, |m| out.push(m));
        }
        assert_eq!(out, [[0x90, 60, 100]]);
    }

    #[test]
    fn realtime_interleaved() {
        // Clock and active sensing inside a message, inside running
        // status, and inside SysEx change nothing.
        assert_eq!(
            parse(&[0x90, 0xF8, 60, 0xFE, 100, 0xF8, 62, 0xFA, 0, 0xF0, 1, 0xF8, 2, 0xF7]),
            [[0x90, 60, 100], [0x90, 62, 0]]
        );
        assert_eq!(
            parse(&[0x90, 60, 100, 62, 0xF8, 90, 0x80, 60, 0]),
            [[0x90, 60, 100], [0x90, 62, 90], [0x80, 60, 0]]
        );
    }

    #[test]
    fn pitch_bend_bytes() {
        assert_eq!(
            parse(&[0xE5, 0, 0x40, 0, 0, 0x7F, 0x7F]),
            [[0xE5, 0, 0x40], [0xE5, 0, 0], [0xE5, 0x7F, 0x7F]]
        );
    }

    #[test]
    fn shorter_messages_pad_their_unused_data_with_zero() {
        assert_eq!(
            parse(&[0xC4, 7, 9, 0xF2, 1, 2, 5, 0xF6]),
            [[0xC4, 7, 0], [0xC4, 9, 0], [0xF2, 1, 2], [0xF6, 0, 0]]
        );
        // A system common message ends running status: the 5 above
        // belonged to nothing. The undefined ones are not messages.
        assert_eq!(parse(&[0xF4, 0xF5, 0xF1, 3]), [[0xF1, 3, 0]]);
    }

    #[test]
    fn stray_data_and_truncated_message_dropped() {
        assert_eq!(parse(&[60, 100, 0x90, 60, 0xB0, 7, 99]), [[0xB0, 7, 99]]);
    }
}
