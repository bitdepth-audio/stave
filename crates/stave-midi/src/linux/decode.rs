//! A sequencer event as the MIDI messages it carries.
//!
//! alsa-lib's coder turns the event back into MIDI bytes (in user
//! space: no sequencer device is involved) and the shared parser reads
//! them, so the kernel's event types are not enumerated here.

use alsa::seq::{Event, MidiEvent};

use super::failed;
use crate::parser::Parser;

/// The most bytes one event decodes to with running status off: a
/// registered or non-registered parameter, as four control changes.
/// System exclusive runs longer and is not decoded: it is not
/// delivered.
const LONGEST: usize = 12;

/// The coder [`messages`] takes: every message it decodes carries its
/// status byte, so no event depends on the one before it.
pub(super) fn decoder() -> Result<MidiEvent, String> {
    let decoder = MidiEvent::new(0).map_err(failed("creating the MIDI decoder"))?;
    decoder.enable_running_status(false);
    Ok(decoder)
}

/// Calls `emit` with each message in `event`. An event that is not
/// MIDI (an announcement) or that the parser keeps nothing of (system
/// exclusive, realtime) emits nothing.
pub(super) fn messages(decoder: &MidiEvent, event: &mut Event, mut emit: impl FnMut([u8; 3])) {
    let mut bytes = [0u8; LONGEST];
    let Ok(len) = decoder.decode(&mut bytes, event) else {
        return;
    };
    // Each event is whole messages: no state to carry.
    let mut parser = Parser::default();
    for &byte in &bytes[..len] {
        parser.feed(byte, &mut emit);
    }
}

#[cfg(test)]
mod tests {
    use alsa::seq::{Addr, EvCtrl, EventType};

    use super::*;

    /// What `event` translates to.
    fn decoded(decoder: &MidiEvent, event: &mut Event) -> Vec<[u8; 3]> {
        let mut got = Vec::new();
        messages(decoder, event, |message| got.push(message));
        got
    }

    /// `bytes` (whole MIDI messages) through alsa-lib's encoder, as a
    /// sender's events, each then translated back.
    fn through_events(bytes: &[u8]) -> Vec<[u8; 3]> {
        let decoder = decoder().unwrap();
        let mut encoder = MidiEvent::new(64).unwrap();
        let (mut rest, mut got) = (bytes, Vec::new());
        while !rest.is_empty() {
            let (used, event) = encoder.encode(rest).unwrap();
            assert_ne!(used, 0, "the encoder took no bytes");
            rest = &rest[used..];
            if let Some(mut event) = event {
                got.extend(decoded(&decoder, &mut event));
            }
        }
        got
    }

    #[test]
    fn notes_keep_channel_key_and_velocity() {
        assert_eq!(
            through_events(&[0x93, 60, 100, 0x83, 60, 9]),
            [[0x93, 60, 100], [0x83, 60, 9]]
        );
    }

    #[test]
    fn a_note_on_with_velocity_zero_stays_a_note_on() {
        assert_eq!(through_events(&[0x90, 64, 0]), [[0x90, 64, 0]]);
    }

    #[test]
    fn each_event_is_a_whole_message_whatever_came_before() {
        // The sender used running status; and the two events decoded in
        // a row share a status, which the decoder must not elide.
        assert_eq!(
            through_events(&[0xB2, 7, 100, 10, 64]),
            [[0xB2, 7, 100], [0xB2, 10, 64]]
        );
    }

    #[test]
    fn pitch_bend_keeps_both_data_bytes() {
        for bend in [
            [0xE1, 0, 0x40],
            [0xE1, 0x7F, 0x7F],
            [0xE1, 0, 0],
            [0xE1, 1, 0x40],
        ] {
            assert_eq!(through_events(&bend), [bend]);
        }
    }

    #[test]
    fn one_data_byte_and_system_common_messages_arrive() {
        assert_eq!(through_events(&[0xC4, 7]), [[0xC4, 7, 0]]);
        assert_eq!(through_events(&[0xD5, 99]), [[0xD5, 99, 0]]);
        assert_eq!(through_events(&[0xA2, 60, 50]), [[0xA2, 60, 50]]);
        assert_eq!(through_events(&[0xF2, 3, 4]), [[0xF2, 3, 4]]);
        assert_eq!(through_events(&[0xF3, 5]), [[0xF3, 5, 0]]);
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
        assert_eq!(decoded(&decoder, &mut event), [[0xB2, 1, 5], [0xB2, 33, 9]]);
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
            decoded(&decoder, &mut event),
            [[0xB4, 99, 3], [0xB4, 98, 17], [0xB4, 6, 100], [0xB4, 38, 1]]
        );
        let mut event = Event::new(EventType::Regparam, &data);
        assert_eq!(
            decoded(&decoder, &mut event),
            [
                [0xB4, 101, 3],
                [0xB4, 100, 17],
                [0xB4, 6, 100],
                [0xB4, 38, 1]
            ]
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
            assert_eq!(decoded(&decoder, &mut event), [[0u8; 3]; 0]);
        }
        // Data bytes inside the short one are not a message of their own,
        // and the next event is read as itself.
        let data = EvCtrl {
            channel: 0,
            param: 7,
            value: 1,
        };
        let mut event = Event::new(EventType::Controller, &data);
        assert_eq!(decoded(&decoder, &mut event), [[0xB0, 7, 1]]);
    }

    #[test]
    fn realtime_and_announcements_emit_nothing() {
        assert_eq!(through_events(&[0xF8, 0xFA, 0xFE]), [[0u8; 3]; 0]);
        let decoder = decoder().unwrap();
        let port = Addr {
            client: 20,
            port: 0,
        };
        let mut event = Event::new(EventType::PortStart, &port);
        assert_eq!(decoded(&decoder, &mut event), [[0u8; 3]; 0]);
    }
}
