//! One connected source's reading, the same on every backend: what
//! the system hands over (a MIDI 1.0 byte stream, one whole message, or
//! Universal MIDI Packets) goes through here to the caller.
//!
//! - To a [`Deliver::Messages`] caller: MIDI 1.0 messages. Bytes go
//!   through the source's own [`Parser`] (running status carries from
//!   one packet to the next); a whole message is passed as it is; UMP is
//!   brought down to MIDI 1.0.
//! - To a [`Deliver::Events`] caller: the source's own
//!   `stave_core::mpe::Decoder` reads every message, MIDI 1.0 or 2.0, so
//!   notes get ids and MPE and MIDI 2.0 per-note input become per-note
//!   expression. A forced MPE zone ([`SourceState::set_mpe`]) is taken
//!   at the source's next input. What the decoder has no place for, and
//!   packets cut short, are counted ([`SourceStatus::unsupported`]),
//!   never dropped silently.
//!
//! Nothing here allocates, locks or blocks: it runs on the system's MIDI
//! thread.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicU8, Ordering};

use stave_core::mpe::{Decoder, Zone};
use stave_core::ump;

use crate::deliver::Deliver;
use crate::parser::{self, Parser};
use crate::source::SourceStatus;

/// A source's reading state and what it reports.
pub(crate) struct SourceState {
    id: u32,
    /// Touched only by the methods that take the input's [`Deliver`],
    /// which is reachable only inside its port's turn (`Port::with`),
    /// one call at a time. A source belongs to one input.
    reading: UnsafeCell<Reading>,
    /// The MPE zone asked for: 0 follows the controller's own
    /// configuration message; 1..=15 forces a lower zone of that many
    /// member channels.
    wanted: AtomicU8,
    /// Lower and upper zone members as the decoder has them.
    zones: AtomicU16,
    unsupported: AtomicU64,
}

// SAFETY: `reading` is reached only through `&mut Deliver`, which the
// input's port gives to one call at a time (see the field); everything
// else is atomic.
unsafe impl Sync for SourceState {}

struct Reading {
    /// Running status across packets: only a byte stream (macOS's
    /// MIDI 1.0 port) needs it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    parser: Parser,
    decoder: Decoder,
    /// The zone the decoder was last set to (`wanted`'s values).
    applied: u8,
}

impl SourceState {
    /// Source `id`, its lower zone forced to `members` channels (0:
    /// follow the controller).
    pub(crate) fn new(id: u32, members: u8) -> Self {
        Self {
            id,
            reading: UnsafeCell::new(Reading {
                parser: Parser::default(),
                decoder: Decoder::new(),
                applied: 0,
            }),
            wanted: AtomicU8::new(members.min(15)),
            zones: AtomicU16::new(0),
            unsupported: AtomicU64::new(0),
        }
    }

    /// The source ID its messages carry (the ALSA backend's lookup).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    /// Force a lower MPE zone of `members` member channels (0: follow
    /// the controller), from the source's next input on.
    pub(crate) fn set_mpe(&self, members: u8) {
        self.wanted.store(members.min(15), Ordering::Release);
    }

    pub(crate) fn status(&self) -> SourceStatus {
        let zones = self.zones.load(Ordering::Relaxed);
        SourceStatus {
            id: self.id,
            lower_zone: zones as u8,
            upper_zone: (zones >> 8) as u8,
            forced: self.wanted.load(Ordering::Relaxed) > 0,
            unsupported: self.unsupported.load(Ordering::Relaxed),
        }
    }

    /// Part of a MIDI 1.0 byte stream (CoreMIDI's packets), stamped
    /// `time`. Whether anything was delivered.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn bytes(&self, to: &mut Deliver, time: u64, bytes: &[u8]) -> bool {
        self.read(to, time, |r, to| {
            let Reading {
                parser, decoder, ..
            } = r;
            let mut delivered = false;
            for &b in bytes {
                parser.feed(b, |m| delivered |= message(decoder, to, m));
            }
            (delivered, 0)
        })
    }

    /// One whole MIDI 1.0 message (WinMM's, the ALSA sequencer's).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn message(&self, to: &mut Deliver, time: u64, m: [u8; 3]) -> bool {
        self.read(to, time, |r, to| (message(&mut r.decoder, to, m), 0))
    }

    /// Universal MIDI Packets laid end to end (CoreMIDI's MIDI 2.0
    /// port), stamped `time`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn ump(&self, to: &mut Deliver, time: u64, words: &[u32]) -> bool {
        self.read(to, time, |r, to| {
            let (mut delivered, mut unsupported) = (false, 0);
            let mut at = 0;
            while at < words.len() {
                let rest = &words[at..];
                if ump::packet_words(rest[0]) > rest.len() {
                    // Truncated: the list ends inside a packet.
                    unsupported += 1;
                    break;
                }
                let (d, u, used) = packet(&mut r.decoder, to, rest);
                delivered |= d;
                unsupported += u;
                at += used.max(1);
            }
            (delivered, unsupported)
        })
    }

    /// Runs `f` on the reading with `to` the caller in its own terms
    /// (`id`, `time` bound), first applying a newly forced zone; then
    /// publishes the zones and counts.
    fn read(
        &self,
        to: &mut Deliver,
        time: u64,
        f: impl FnOnce(&mut Reading, &mut To) -> (bool, u64),
    ) -> bool {
        // SAFETY: `to` is the input's `Deliver`, reachable only inside
        // its port's turn, so no other call is in `reading` (see the
        // field).
        let r = unsafe { &mut *self.reading.get() };
        let mut to = To {
            deliver: to,
            id: self.id,
            time,
        };
        let mut delivered = false;
        if to.events() {
            let wanted = self.wanted.load(Ordering::Acquire);
            if wanted != r.applied {
                r.decoder.configure(0, Zone::Lower, wanted, &mut |e| {
                    delivered |= to.event(e.kind)
                });
                r.applied = wanted;
            }
        }
        let (d, mut unsupported) = f(r, &mut to);
        delivered |= d;
        unsupported += u64::from(r.decoder.take_unsupported());
        if unsupported > 0 {
            self.unsupported.fetch_add(unsupported, Ordering::Relaxed);
        }
        let zones = u16::from(r.decoder.members(Zone::Lower))
            | u16::from(r.decoder.members(Zone::Upper)) << 8;
        self.zones.store(zones, Ordering::Relaxed);
        delivered
    }
}

/// The caller, with the source and time of what is being read.
struct To<'a> {
    deliver: &'a mut Deliver,
    id: u32,
    time: u64,
}

impl To<'_> {
    fn events(&self) -> bool {
        self.deliver.takes_events()
    }

    /// Delivers a MIDI 1.0 message to a message caller.
    fn message(&mut self, m: [u8; 3]) -> bool {
        match self.deliver {
            Deliver::Messages(f) => {
                f(self.id, self.time, m);
                true
            }
            Deliver::Events(_) => false,
        }
    }

    /// Delivers an event to an event caller.
    fn event(&mut self, e: stave_core::EventKind) -> bool {
        match self.deliver {
            Deliver::Events(f) => {
                f(self.id, self.time, e);
                true
            }
            Deliver::Messages(_) => false,
        }
    }
}

/// A complete MIDI 1.0 message, as the caller takes it. To an event
/// caller only channel messages mean anything; system common ones are
/// not events.
fn message(decoder: &mut Decoder, to: &mut To, m: [u8; 3]) -> bool {
    if !to.events() {
        return to.message(m);
    }
    if !(0x80..0xF0).contains(&m[0]) {
        return false;
    }
    let mut delivered = false;
    decoder.midi1(0, m[0], m[1], m[2], &mut |e| delivered |= to.event(e.kind));
    delivered
}

/// The whole packet at the front of `words`: whether it delivered,
/// what it counted unsupported, and the words it took.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn packet(decoder: &mut Decoder, to: &mut To, words: &[u32]) -> (bool, u64, usize) {
    if to.events() {
        // What the decoder has no place for it counts itself (taken in
        // `read`).
        let mut delivered = false;
        let used = decoder.ump(0, words, &mut |e| delivered |= to.event(e.kind));
        return (delivered, 0, used);
    }
    // To a message caller: down to MIDI 1.0. A MIDI 1.0 or system packet
    // carries the message's bytes; a MIDI 2.0 one is brought down at
    // MIDI 1.0's resolution. System exclusive and the rest are not
    // messages a caller takes.
    let (parsed, used) = ump::parse(words);
    let w0 = words[0];
    let bytes = match w0 >> 28 {
        0x1 | 0x2 => {
            let [_, status, d1, d2] = w0.to_be_bytes();
            parser::first([status, d1, d2])
        }
        0x4 => match parsed {
            Ok(m) => m.to_midi1(),
            Err(ump::Skip::Undefined) => return (false, 1, used),
            Err(_) => None,
        },
        _ => None,
    };
    let delivered = bytes.is_some_and(|m| to.message(m));
    (delivered, 0, used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::{EventKind, NoteExpressionKind, NoteKind};

    type Got = Vec<(u32, u64, EventKind)>;

    fn events() -> (Deliver, std::sync::mpsc::Receiver<(u32, u64, EventKind)>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let deliver = Deliver::Events(Box::new(move |s, t, e| {
            let _ = tx.send((s, t, e));
        }));
        (deliver, rx)
    }

    fn messages() -> (Deliver, std::sync::mpsc::Receiver<(u32, u64, [u8; 3])>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let deliver = Deliver::Messages(Box::new(move |s, t, m| {
            let _ = tx.send((s, t, m));
        }));
        (deliver, rx)
    }

    #[test]
    fn midi_2_packets_decode_into_events_with_their_times_and_ids() {
        let (mut to, rx) = events();
        let src = SourceState::new(7, 0);
        // MIDI 2.0 note on (key 60, velocity 0xC000, pitch attribute
        // 60.5 in 7.9), per-note pitch bend, then the note off.
        let on = [0x4090_3C03, 0xC000_7900];
        let bend = [0x4060_3C00, 0xA000_0000];
        let off = [0x4080_3C00, 0x0000_0000];
        assert!(src.ump(&mut to, 1000, &on));
        assert!(src.ump(&mut to, 2000, &bend));
        assert!(src.ump(&mut to, 3000, &off));
        let got: Got = rx.try_iter().collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(
            got.iter().map(|g| (g.0, g.1)).collect::<Vec<_>>(),
            [(7, 1000), (7, 2000), (7, 3000)]
        );
        let EventKind::Note(n) = got[0].2 else {
            panic!("{:?}", got[0])
        };
        assert_eq!((n.key, n.tuning), (60, 0.5));
        assert!((n.velocity - 0xC000 as f64 / 65535.0).abs() < 1e-9);
        let EventKind::NoteExpression(x) = got[1].2 else {
            panic!("{:?}", got[1])
        };
        assert_eq!(x.note.note_id, n.note_id);
        assert_eq!(x.kind, NoteExpressionKind::Pitch);
        assert_eq!(src.status().unsupported, 0);
    }

    #[test]
    fn a_truncated_packet_and_an_undefined_one_are_counted() {
        let (mut to, rx) = events();
        let src = SourceState::new(7, 0);
        // A note on cut after its first word.
        assert!(!src.ump(&mut to, 1, &[0x4090_3C00]));
        // MIDI 2.0 status 0x7 is undefined.
        assert!(!src.ump(&mut to, 2, &[0x4070_3C00, 0]));
        assert_eq!(rx.try_iter().count(), 0);
        assert_eq!(src.status().unsupported, 2);
    }

    #[test]
    fn a_forced_zone_turns_member_channel_bends_into_per_note_pitch() {
        let (mut to, rx) = events();
        let src = SourceState::new(9, 15);
        // MIDI 1.0 in UMP (type 2): note on channel 2, bend on channel 2.
        src.ump(&mut to, 5, &[0x2091_4064, 0x20E1_0060]);
        let kinds: Vec<EventKind> = rx.try_iter().map(|g| g.2).collect();
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::NoteExpression(_))),
            "{kinds:?}"
        );
        assert_eq!(src.status().lower_zone, 15);
        assert!(src.status().forced);
        // Following the controller again ends the zone.
        src.set_mpe(0);
        src.message(&mut to, 6, [0x80, 0, 0]);
        assert_eq!((src.status().lower_zone, src.status().forced), (0, false));
    }

    #[test]
    fn midi_1_bytes_and_messages_reach_the_decoder_the_same() {
        let (mut to, rx) = events();
        let src = SourceState::new(3, 0);
        // Running status across two calls, then a whole message.
        src.bytes(&mut to, 10, &[0x93, 60, 100, 60]);
        src.bytes(&mut to, 11, &[0]);
        src.message(&mut to, 12, [0xB0, 74, 64]);
        // System common is no event.
        assert!(!src.message(&mut to, 13, [0xF2, 1, 2]));
        let got: Got = rx.try_iter().collect();
        let kinds: Vec<_> = got
            .iter()
            .map(|g| match g.2 {
                EventKind::Note(n) => format!("{:?} {} {}", n.kind, n.channel, n.key),
                EventKind::Expression(_) => "expression".into(),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(kinds, ["On 3 60", "Off 3 60", "expression"]);
        let EventKind::Note(on) = got[0].2 else {
            unreachable!()
        };
        assert_eq!(on.kind, NoteKind::On);
        assert!(
            (on.velocity - 100.0 / 127.0).abs() < 1e-9,
            "MIDI 1.0's 7 bits read exactly: {}",
            on.velocity
        );
        assert_eq!(
            got.iter().map(|g| (g.0, g.1)).collect::<Vec<_>>(),
            [(3, 10), (3, 11), (3, 12)]
        );
    }

    #[test]
    fn a_message_caller_gets_midi_1_bytes_whatever_came_in() {
        let (mut to, rx) = messages();
        let src = SourceState::new(5, 15);
        src.bytes(&mut to, 1, &[0x90, 60, 100, 61, 64]);
        src.message(&mut to, 2, [0xF2, 1, 2]);
        // UMP: MIDI 1.0 (a program change's unused byte is not a second
        // one), system common, realtime (nothing), MIDI 2.0 brought
        // down, and a system exclusive packet (nothing).
        src.ump(
            &mut to,
            3,
            &[
                0x20C4_0709,
                0x10F3_0500,
                0x10F8_0000,
                0x4090_3C00,
                0xFFFF_0000,
                0x3001_7E00,
                0,
            ],
        );
        let got: Vec<[u8; 3]> = rx.try_iter().map(|g| g.2).collect();
        assert_eq!(
            got,
            [
                [0x90, 60, 100],
                [0x90, 61, 64],
                [0xF2, 1, 2],
                [0xC4, 7, 0],
                [0xF3, 5, 0],
                [0x90, 60, 127],
            ]
        );
        // A forced zone means nothing to a message caller.
        assert_eq!(src.status().lower_zone, 0);
    }
}
