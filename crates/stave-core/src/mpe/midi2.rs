//! Stave events into MIDI 2.0 channel voice messages, for a plugin that
//! takes MIDI 2.0 (an Audio Unit declaring it): the inverse of
//! [`Decoder`](super::Decoder)'s MIDI 2.0 path, proven by a round-trip
//! property test.
//!
//! | event | MIDI 2.0 |
//! |---|---|
//! | note on | note on, 16-bit velocity, its tuning as the pitch 7.9 attribute |
//! | note off, choke | note off |
//! | `Pitch` | registered per-note controller #3 (absolute pitch 7.25) |
//! | `Timbre` | assignable per-note controller 74 |
//! | `Pressure` | poly pressure |
//! | channel expression | its MIDI 1.0 message at MIDI 2.0 resolution |
//!
//! MIDI 2.0 names a note by channel and key, not by id: notes are tracked
//! (a fixed array) to find which channel and key a note id is on. Volume,
//! pan, vibrato and expression have no per-note carrier the decoder reads,
//! and are counted ([`EncoderCounts::uncarried`]), as is everything else
//! that cannot be said. Nothing allocates.

use crate::event::{Event, EventKind, NoteEvent, NoteKind};
use crate::note_expression::{NoteExpressionEvent, NoteExpressionKind, NoteRef};
use crate::ump::{self, Attribute, ChannelVoice, Message};

use super::EncoderCounts;

const TRACKED: usize = 64;

#[derive(Copy, Clone, Debug)]
struct Tracked {
    live: bool,
    note: NoteRef,
    channel: u8,
    key: u8,
    tuning: f32,
}

const UNTRACKED: Tracked = Tracked {
    live: false,
    note: NoteRef::ANY,
    channel: 0,
    key: 0,
    tuning: 0.0,
};

/// Stave events into MIDI 2.0 channel voice messages (see the module).
#[derive(Clone, Debug)]
pub struct Midi2Encoder {
    notes: [Tracked; TRACKED],
    counts: EncoderCounts,
}

impl Default for Midi2Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Midi2Encoder {
    pub const fn new() -> Self {
        Self {
            notes: [UNTRACKED; TRACKED],
            counts: EncoderCounts {
                uncarried: 0,
                clamped: 0,
                untracked: 0,
                shared: 0,
            },
        }
    }

    /// Forget every note (the plugin was reset).
    pub fn reset(&mut self) {
        self.notes = [UNTRACKED; TRACKED];
    }

    pub fn counts(&self) -> EncoderCounts {
        self.counts
    }

    /// The counts, zeroed.
    pub fn take_counts(&mut self) -> EncoderCounts {
        core::mem::take(&mut self.counts)
    }

    /// One event as MIDI 2.0 messages on group 0, in order, all at the
    /// event's frame.
    pub fn encode(&mut self, event: &Event, out: &mut impl FnMut(ChannelVoice)) {
        match event.kind {
            EventKind::Note(n) => match n.kind {
                NoteKind::On => self.note_on(&n, out),
                NoteKind::Off => self.note_off(&n, false, out),
                NoteKind::Choke => self.note_off(&n, true, out),
            },
            EventKind::Expression(x) => {
                let [status, d1, d2] = x.to_midi();
                match ump::from_midi1(status, d1, d2) {
                    Ok(m) => out(m),
                    Err(_) => self.counts.uncarried += 1,
                }
            }
            EventKind::NoteExpression(x) => self.expression(&x, out),
        }
    }

    fn note_on(&mut self, n: &NoteEvent, out: &mut impl FnMut(ChannelVoice)) {
        let Some((channel, key)) = place(n.channel, n.key) else {
            self.counts.untracked += 1;
            return;
        };
        // MIDI 2.0 has one note per channel and key: a second ends the
        // first at the receiver, and its expression stops here too.
        for t in self
            .notes
            .iter_mut()
            .filter(|t| t.live && t.channel == channel && t.key == key)
        {
            t.live = false;
            self.counts.shared += 1;
        }
        let note = n.note_ref();
        match self.notes.iter_mut().find(|t| !t.live) {
            Some(t) => {
                *t = Tracked {
                    live: true,
                    note,
                    channel,
                    key,
                    tuning: n.tuning,
                }
            }
            None => self.counts.untracked += 1,
        }
        let attribute = if n.tuning == 0.0 {
            Attribute::None
        } else {
            let pitch = f32::from(key) + n.tuning;
            if !(0.0..128.0).contains(&pitch) {
                self.counts.clamped += 1;
            }
            Attribute::Pitch(ump::to_7_9(pitch))
        };
        out(voice(
            channel,
            Message::NoteOn {
                key,
                velocity: velocity16(n.velocity),
                attribute,
            },
        ));
    }

    fn note_off(&mut self, n: &NoteEvent, choke: bool, out: &mut impl FnMut(ChannelVoice)) {
        let target = n.note_ref();
        let velocity = if choke { 0 } else { velocity16(n.velocity) };
        let mut sent = false;
        for t in self.notes.iter_mut() {
            if !(t.live && target.matches(t.note.note_id, t.note.channel, t.note.key)) {
                continue;
            }
            t.live = false;
            sent = true;
            out(voice(
                t.channel,
                Message::NoteOff {
                    key: t.key,
                    velocity,
                    attribute: Attribute::None,
                },
            ));
        }
        // A note the encoder never tracked (full, or out of range) still
        // ends where its event says.
        if !sent && n.note_id < 0 {
            if let Some((channel, key)) = place(n.channel, n.key) {
                out(voice(
                    channel,
                    Message::NoteOff {
                        key,
                        velocity,
                        attribute: Attribute::None,
                    },
                ));
            }
        }
    }

    fn expression(&mut self, x: &NoteExpressionEvent, out: &mut impl FnMut(ChannelVoice)) {
        for i in 0..TRACKED {
            let t = self.notes[i];
            if !(t.live && x.note.matches(t.note.note_id, t.note.channel, t.note.key)) {
                continue;
            }
            let message = match x.kind {
                NoteExpressionKind::Pitch => {
                    let pitch = f32::from(t.key) + t.tuning + x.value;
                    if !(0.0..128.0).contains(&pitch) {
                        self.counts.clamped += 1;
                    }
                    Message::RegisteredPerNote {
                        key: t.key,
                        index: ump::PITCH_7_25,
                        value: ump::to_7_25(pitch),
                    }
                }
                NoteExpressionKind::Timbre => Message::AssignablePerNote {
                    key: t.key,
                    index: ump::TIMBRE_CONTROLLER,
                    value: ump::from_unipolar(x.value),
                },
                NoteExpressionKind::Pressure => Message::PolyPressure {
                    key: t.key,
                    value: ump::from_unipolar(x.value),
                },
                _ => {
                    self.counts.uncarried += 1;
                    return;
                }
            };
            out(voice(t.channel, message));
        }
    }
}

fn voice(channel: u8, message: Message) -> ChannelVoice {
    ChannelVoice {
        group: 0,
        channel,
        message,
    }
}

/// A note's channel (any → 0) and key, if MIDI can name them.
fn place(channel: i16, key: i16) -> Option<(u8, u8)> {
    let channel = if channel < 0 { 0 } else { channel };
    ((0..16).contains(&channel) && (0..128).contains(&key)).then_some((channel as u8, key as u8))
}

fn velocity16(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpe::Decoder;
    use crate::ump::tests::Rng;

    /// Each note's sounding pitch offset (tuning + Pitch), timbre and
    /// pressure, and whether it is held, by note on order: what was sent
    /// and what the decoder made of it, compared slot by slot.
    #[derive(Default)]
    struct Notes {
        order: Vec<i32>,
        tuning: Vec<f32>,
        values: Vec<[f32; 3]>,
        held: Vec<bool>,
    }

    impl Notes {
        fn play(&mut self, e: &Event) {
            let slot = |s: &Self, id: i32| s.order.iter().position(|&o| o == id);
            match e.kind {
                EventKind::Note(n) if n.kind == NoteKind::On => {
                    self.order.push(n.note_id);
                    self.tuning.push(n.tuning);
                    self.values.push([n.tuning, 0.0, 0.0]);
                    self.held.push(true);
                }
                EventKind::Note(n) => {
                    if let Some(i) = slot(self, n.note_id) {
                        self.held[i] = false;
                    }
                }
                EventKind::NoteExpression(x) => {
                    if let Some(i) = slot(self, x.note.note_id) {
                        match x.kind {
                            NoteExpressionKind::Pitch => {
                                self.values[i][0] = self.tuning[i] + x.value
                            }
                            NoteExpressionKind::Timbre => self.values[i][1] = x.value,
                            _ => self.values[i][2] = x.value,
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn send(enc: &mut Midi2Encoder, dec: &mut Decoder, e: &Event, heard: &mut Notes) {
        let mut words = Vec::new();
        enc.encode(e, &mut |m| words.extend_from_slice(&m.to_words()));
        let mut rest = &words[..];
        while !rest.is_empty() {
            let used = dec.ump(0, rest, &mut |d| heard.play(&d));
            rest = &rest[used..];
        }
    }

    #[test]
    fn encoding_then_decoding_gives_back_each_held_notes_expression() {
        for seed in 0..300 {
            let mut r = Rng(5000 + seed);
            let mut enc = Midi2Encoder::new();
            let mut dec = Decoder::new();
            let (mut sent, mut heard) = (Notes::default(), Notes::default());
            // (id, channel, key): one note per channel and key, as MIDI
            // 2.0 without note ids can tell them apart.
            let mut held: Vec<(i32, i16, i16)> = Vec::new();
            let mut next_id = 100;
            for step in 0..400 {
                let event = match r.below(6) {
                    0 if held.len() < 24 => {
                        let (channel, key) = (r.below(16) as i16, 30 + r.below(60) as i16);
                        if held.iter().any(|h| (h.1, h.2) == (channel, key)) {
                            continue;
                        }
                        next_id += 1;
                        held.push((next_id, channel, key));
                        let tuning = (r.below(200) as f32 - 100.0) / 10.0;
                        Event::note(
                            0,
                            NoteEvent::on(key, r.below(1000) as f64 / 999.0)
                                .with_id(next_id)
                                .with_tuning(tuning)
                                .with_channel(channel),
                        )
                    }
                    1 if !held.is_empty() => {
                        let (id, channel, key) = held.remove(r.below(held.len() as u64) as usize);
                        Event::note(
                            0,
                            NoteEvent::off(key, 0.0).with_id(id).with_channel(channel),
                        )
                    }
                    _ if !held.is_empty() => {
                        let (id, _, _) = held[r.below(held.len() as u64) as usize];
                        let (kind, value) = match r.below(3) {
                            0 => (
                                NoteExpressionKind::Pitch,
                                r.below(4001) as f32 / 100.0 - 20.0,
                            ),
                            1 => (NoteExpressionKind::Timbre, r.below(1000) as f32 / 999.0),
                            _ => (NoteExpressionKind::Pressure, r.below(1000) as f32 / 999.0),
                        };
                        Event::note_expression(0, NoteRef::id(id), kind, value)
                    }
                    _ => continue,
                };
                sent.play(&event);
                send(&mut enc, &mut dec, &event, &mut heard);
                assert_eq!(
                    sent.order.len(),
                    heard.order.len(),
                    "seed {seed} step {step}"
                );
                for i in 0..sent.order.len() {
                    assert_eq!(
                        sent.held[i], heard.held[i],
                        "seed {seed} step {step} note {i}"
                    );
                    if !sent.held[i] {
                        continue;
                    }
                    let (want, got) = (sent.values[i], heard.values[i]);
                    // Tuning rides the 7.9 attribute (1/512 semitone);
                    // Pitch is absolute 7.25 (exact to f32 here).
                    assert!(
                        (want[0] - got[0]).abs() <= 0.5 / 512.0 + 1e-4,
                        "seed {seed} step {step} pitch: {want:?} vs {got:?}"
                    );
                    for k in 1..3 {
                        assert!(
                            (want[k] - got[k]).abs() <= 1e-6,
                            "seed {seed} step {step}: {want:?} vs {got:?}"
                        );
                    }
                }
            }
            assert_eq!(enc.counts(), EncoderCounts::default(), "seed {seed}");
            assert_eq!(dec.unsupported(), 0, "seed {seed}");
        }
    }

    #[test]
    fn what_midi_2_cannot_say_is_counted() {
        let mut enc = Midi2Encoder::new();
        let mut out = Vec::new();
        enc.encode(
            &Event::note(0, NoteEvent::on(60, 1.0).with_id(1)),
            &mut |m| out.push(m),
        );
        for kind in [
            NoteExpressionKind::Volume,
            NoteExpressionKind::Pan,
            NoteExpressionKind::Vibrato,
            NoteExpressionKind::Expression,
        ] {
            enc.encode(
                &Event::note_expression(0, NoteRef::id(1), kind, 0.5),
                &mut |m| out.push(m),
            );
        }
        assert_eq!(out.len(), 1, "only the note on: {out:?}");
        assert_eq!(enc.take_counts().uncarried, 4);
        // A key MIDI cannot name never sounds, and says so.
        enc.encode(&Event::note(0, NoteEvent::on(200, 1.0)), &mut |m| {
            out.push(m)
        });
        assert_eq!((out.len(), enc.take_counts().untracked), (1, 1));
    }

    #[test]
    fn a_wildcard_reaches_every_matching_note() {
        let mut enc = Midi2Encoder::new();
        let mut out = Vec::new();
        for (id, ch, key) in [(1, 0, 60), (2, 3, 64), (3, 3, 67)] {
            enc.encode(
                &Event::note(0, NoteEvent::on(key, 1.0).with_id(id).with_channel(ch)),
                &mut |m| out.push(m),
            );
        }
        out.clear();
        enc.encode(
            &Event::note_expression(0, NoteRef::key(3, -1), NoteExpressionKind::Pressure, 1.0),
            &mut |m| out.push(m),
        );
        let keys: Vec<_> = out
            .iter()
            .map(|m| match m.message {
                Message::PolyPressure { key, value } => (m.channel, key, value),
                ref other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(keys, [(3, 64, u32::MAX), (3, 67, u32::MAX)]);
    }
}
