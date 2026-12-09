//! A sequencer event as the MIDI messages it carries.
//!
//! alsa-lib's coder turns the event back into MIDI bytes (in user
//! space: no sequencer device is involved) and the shared parser reads
//! them, so the kernel's event types are not enumerated here.

use alsa::seq::{Event, MidiEvent};

use super::failed;
use crate::message::Message;
use crate::parser::Parser;

/// The most bytes one event decodes to with running status off: a
/// registered or non-registered parameter, as four control changes.
/// System exclusive runs longer and is not decoded: the message model
/// has none.
const LONGEST: usize = 12;

/// The coder [`messages`] takes: every message it decodes carries its
/// status byte, so no event depends on the one before it.
pub(super) fn decoder() -> Result<MidiEvent, String> {
    let decoder = MidiEvent::new(0).map_err(failed("creating the MIDI decoder"))?;
    decoder.enable_running_status(false);
    Ok(decoder)
}

/// Calls `emit` with each message in `event`, from `source` at `time`.
/// An event that is not MIDI (an announcement) or that the parser
/// keeps nothing of (system exclusive, realtime) emits nothing.
pub(super) fn messages(
    decoder: &MidiEvent,
    event: &mut Event,
    source: u32,
    time: u64,
    mut emit: impl FnMut(Message),
) {
    let mut bytes = [0u8; LONGEST];
    let Ok(len) = decoder.decode(&mut bytes, event) else {
        return;
    };
    // Each event is whole messages: no state to carry.
    let mut parser = Parser::default();
    for &byte in &bytes[..len] {
        parser.feed(byte, |kind| emit(Message { source, time, kind }));
    }
}

#[cfg(test)]
mod tests {
    use alsa::seq::{Addr, EvCtrl, EventType};

    use super::*;
    use crate::message::Kind;

    const SOURCE: u32 = 0xABCD;
    const TIME: u64 = 77;

    /// What `event` translates to; every message must carry the source
    /// and time given.
    fn kinds(decoder: &MidiEvent, event: &mut Event) -> Vec<Kind> {
        let mut got = Vec::new();
        messages(decoder, event, SOURCE, TIME, |m| {
            assert_eq!((m.source, m.time), (SOURCE, TIME));
            got.push(m.kind);
        });
        got
    }

    /// `bytes` (whole MIDI messages) through alsa-lib's encoder, as a
    /// sender's events, each then translated back.
    fn through_events(bytes: &[u8]) -> Vec<Kind> {
        let decoder = decoder().unwrap();
        let mut encoder = MidiEvent::new(64).unwrap();
        let (mut rest, mut got) = (bytes, Vec::new());
        while !rest.is_empty() {
            let (used, event) = encoder.encode(rest).unwrap();
            assert_ne!(used, 0, "the encoder took no bytes");
            rest = &rest[used..];
            if let Some(mut event) = event {
                got.extend(kinds(&decoder, &mut event));
            }
        }
        got
    }

    fn cc(ch: u8, cc: u8, value: u8) -> Kind {
        Kind::Cc { ch, cc, value }
    }

    #[test]
    fn notes_keep_channel_key_and_velocity() {
        assert_eq!(
            through_events(&[0x93, 60, 100, 0x83, 60, 9]),
            [
                Kind::NoteOn {
                    ch: 3,
                    key: 60,
                    vel: 100
                },
                Kind::NoteOff {
                    ch: 3,
                    key: 60,
                    vel: 9
                }
            ]
        );
    }

    #[test]
    fn a_note_on_with_velocity_zero_is_a_note_off() {
        assert_eq!(
            through_events(&[0x90, 64, 0]),
            [Kind::NoteOff {
                ch: 0,
                key: 64,
                vel: 0
            }]
        );
    }

    #[test]
    fn each_event_is_a_whole_message_whatever_came_before() {
        // The sender used running status; and the two events decoded in
        // a row share a status, which the decoder must not elide.
        assert_eq!(
            through_events(&[0xB2, 7, 100, 10, 64]),
            [cc(2, 7, 100), cc(2, 10, 64)]
        );
    }

    #[test]
    fn pitch_bend_spans_its_range() {
        let bend = |value| Kind::PitchBend { ch: 1, value };
        assert_eq!(through_events(&[0xE1, 0, 0x40]), [bend(0)]);
        assert_eq!(through_events(&[0xE1, 0x7F, 0x7F]), [bend(8191)]);
        assert_eq!(through_events(&[0xE1, 0, 0]), [bend(-8192)]);
        assert_eq!(through_events(&[0xE1, 1, 0x40]), [bend(1)]);
    }

    #[test]
    fn one_data_byte_and_system_common_messages_arrive() {
        let other = |status, data| Kind::Other { status, data };
        assert_eq!(through_events(&[0xC4, 7]), [other(0xC4, [7, 0])]);
        assert_eq!(through_events(&[0xD5, 99]), [other(0xD5, [99, 0])]);
        assert_eq!(through_events(&[0xA2, 60, 50]), [other(0xA2, [60, 50])]);
        assert_eq!(through_events(&[0xF2, 3, 4]), [other(0xF2, [3, 4])]);
        assert_eq!(through_events(&[0xF3, 5]), [other(0xF3, [5, 0])]);
    }

    #[test]
    fn a_14_bit_controller_event_is_its_two_control_changes() {
        let decoder = decoder().unwrap();
        let data = EvCtrl {
            channel: 2,
            param: 1,
            value: (5 << 7) | 9,
        };
        let mut event = Event::new(EventType::Control14, &data);
        assert_eq!(kinds(&decoder, &mut event), [cc(2, 1, 5), cc(2, 33, 9)]);
    }

    #[test]
    fn a_parameter_event_is_its_four_control_changes() {
        // The longest translation there is: LONGEST bytes.
        let decoder = decoder().unwrap();
        let data = EvCtrl {
            channel: 4,
            param: (3 << 7) | 17,
            value: (100 << 7) | 1,
        };
        let mut event = Event::new(EventType::Nonregparam, &data);
        assert_eq!(
            kinds(&decoder, &mut event),
            [cc(4, 99, 3), cc(4, 98, 17), cc(4, 6, 100), cc(4, 38, 1)]
        );
        let mut event = Event::new(EventType::Regparam, &data);
        assert_eq!(
            kinds(&decoder, &mut event),
            [cc(4, 101, 3), cc(4, 100, 17), cc(4, 6, 100), cc(4, 38, 1)]
        );
    }

    #[test]
    fn system_exclusive_of_any_length_emits_nothing_and_disturbs_nothing() {
        let decoder = decoder().unwrap();
        let mut long = vec![0xF0];
        long.extend([0x55; 30]);
        long.push(0xF7);
        for sysex in [&long[..], &[0xF0, 0x7E, 0x7F, 6, 1, 0xF7]] {
            let mut event = Event::new_ext(EventType::Sysex, sysex);
            assert_eq!(kinds(&decoder, &mut event), []);
        }
        // Data bytes inside the short one are not a message of their own,
        // and the next event is read as itself.
        let data = EvCtrl {
            channel: 0,
            param: 7,
            value: 1,
        };
        let mut event = Event::new(EventType::Controller, &data);
        assert_eq!(kinds(&decoder, &mut event), [cc(0, 7, 1)]);
    }

    #[test]
    fn realtime_and_announcements_emit_nothing() {
        assert_eq!(through_events(&[0xF8, 0xFA, 0xFE]), []);
        let decoder = decoder().unwrap();
        let port = Addr {
            client: 20,
            port: 0,
        };
        let mut event = Event::new(EventType::PortStart, &port);
        assert_eq!(kinds(&decoder, &mut event), []);
    }
}
