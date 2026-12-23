//! A block's notes as MIDI, for a plugin that takes nothing else (an
//! Audio Unit, a CLAP plugin whose note port speaks only MIDI). Per
//! instance: plain notes on their own channels, or, once the engine
//! asks ([`Processor::set_mpe`](super::Processor::set_mpe)), MPE through
//! stave-core's [`Encoder`], each note on its own member channel with its
//! pitch, timbre and pressure; or, for a plugin that asks for MIDI 2.0
//! (an Audio Unit's `AudioUnitMIDIProtocol`), MIDI 2.0 through
//! [`Midi2Encoder`], per-note expression on each note's own channel and
//! key. Fixed size; nothing allocates.

use stave_core::mpe::{Encoder, EncoderConfig, Midi2Encoder};
use stave_core::{ump, Event, EventKind, NoteKind};

/// Notes and per-note expression as MIDI 1.0 bytes.
pub struct MidiOut {
    encoder: Option<Encoder>,
    /// MIDI 2.0 instead (then `encoder` is `None`).
    midi2: Option<Midi2Encoder>,
    /// The zone setup is still to be sent (before the next event).
    unstarted: bool,
    /// Per-note expression with no MIDI 1.0 carrier: any, without MPE;
    /// with it, what the encoder counts (volume, pan, vibrato,
    /// expression, pitch past the bend range, untracked notes).
    pub uncarried: u64,
}

impl Default for MidiOut {
    fn default() -> Self {
        Self::new(None)
    }
}

impl MidiOut {
    /// Plain notes (`None`) or MPE set up by `mpe`.
    pub fn new(mpe: Option<EncoderConfig>) -> Self {
        Self {
            encoder: mpe.map(Encoder::new),
            midi2: None,
            unstarted: mpe.is_some(),
            uncarried: 0,
        }
    }

    /// MIDI 2.0 (send with [`event_ump`](Self::event_ump)).
    pub fn midi2() -> Self {
        Self {
            encoder: None,
            midi2: Some(Midi2Encoder::new()),
            unstarted: false,
            uncarried: 0,
        }
    }

    /// Whether per-note expression goes out as MPE.
    pub fn is_mpe(&self) -> bool {
        self.encoder.is_some()
    }

    /// Whether events go out as MIDI 2.0 Universal MIDI Packets.
    pub fn is_midi2(&self) -> bool {
        self.midi2.is_some()
    }

    /// `event` as Universal MIDI Packets, each through `send` in order:
    /// MIDI 2.0 when [`is_midi2`](Self::is_midi2), otherwise what
    /// [`event`](Self::event) sends, as MIDI 1.0 packets.
    pub fn event_ump(&mut self, event: &Event, send: &mut impl FnMut(&[u32])) {
        let Some(encoder) = &mut self.midi2 else {
            return self.event(event, &mut |[status, d1, d2]| {
                midi1_ump(status, d1, d2, send)
            });
        };
        encoder.encode(event, &mut |m| {
            let words = m.to_words();
            send(&words[..ump::packet_words(words[0])]);
        });
        let c = encoder.take_counts();
        self.uncarried += u64::from(c.uncarried + c.clamped + c.untracked);
    }

    /// `event` as MIDI 1.0 messages, through `send` in order (with MPE,
    /// the zone's setup first, once).
    pub fn event(&mut self, event: &Event, send: &mut impl FnMut([u8; 3])) {
        match &mut self.encoder {
            Some(encoder) => {
                if core::mem::take(&mut self.unstarted) {
                    encoder.start(send);
                }
                encoder.encode(event, send);
                let c = encoder.take_counts();
                self.uncarried += u64::from(c.uncarried + c.clamped + c.untracked);
            }
            None => match event.kind {
                EventKind::Note(n) => {
                    if n.kind == NoteKind::On && (0..128).contains(&n.key) {
                        let velocity14 =
                            ((n.velocity.clamp(0.0, 1.0) * 16_383.0).round() as u16).max(128);
                        send([
                            0xB0 | n.channel.clamp(0, 15) as u8,
                            88,
                            (velocity14 & 0x7F) as u8,
                        ]);
                        send([
                            0x90 | n.channel.clamp(0, 15) as u8,
                            n.key as u8,
                            ((velocity14 >> 7) as u8).max(1),
                        ]);
                        return;
                    }
                    if let Some(bytes) = note_bytes(&n) {
                        send(bytes);
                    }
                }
                EventKind::Expression(x) => send(x.to_midi()),
                EventKind::NoteExpression(_) => self.uncarried += 1,
                _ => {}
            },
        }
    }
}

/// A MIDI 1.0 message as one MIDI 1.0 Universal MIDI Packet (type 2,
/// group 0).
pub fn midi1_ump(status: u8, d1: u8, d2: u8, send: &mut impl FnMut(&[u32])) {
    send(&[0x2000_0000 | u32::from(status) << 16 | u32::from(d1) << 8 | u32::from(d2)]);
}

/// A note as MIDI 1.0 bytes (a choke is an off); `None` for a key
/// outside 0..=127.
pub fn note_bytes(n: &stave_core::NoteEvent) -> Option<[u8; 3]> {
    let (status, velocity) = match n.kind {
        NoteKind::On => (0x90, (n.velocity * 127.0).round().clamp(1.0, 127.0) as u8),
        NoteKind::Off | NoteKind::Choke => {
            (0x80, (n.velocity * 127.0).round().clamp(0.0, 127.0) as u8)
        }
    };
    if !(0..128).contains(&n.key) {
        return None;
    }
    Some([status | n.channel.clamp(0, 15) as u8, n.key as u8, velocity])
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::mpe::Decoder;
    use stave_core::{NoteEvent, NoteExpressionKind, NoteRef};

    fn bytes(out: &mut MidiOut, events: &[Event]) -> Vec<[u8; 3]> {
        let mut v = Vec::new();
        for e in events {
            out.event(e, &mut |b| v.push(b));
        }
        v
    }

    #[test]
    fn without_mpe_notes_go_as_they_are_and_expression_is_counted() {
        let mut out = MidiOut::new(None);
        let sent = bytes(
            &mut out,
            &[
                Event::note(0, NoteEvent::on(60, 1.0).with_channel(3)),
                Event::note_expression(0, NoteRef::ANY, NoteExpressionKind::Pitch, 1.0),
                Event::note(0, NoteEvent::off(60, 0.0).with_channel(3)),
            ],
        );
        assert_eq!(sent, [[0xB3, 88, 127], [0x93, 60, 127], [0x83, 60, 0]]);
        assert_eq!(out.uncarried, 1);
    }

    #[test]
    fn with_mpe_a_receiver_hears_each_notes_own_pitch() {
        let mut out = MidiOut::new(Some(EncoderConfig::default()));
        let sent = bytes(
            &mut out,
            &[
                Event::note(0, NoteEvent::on(60, 1.0).with_id(1)),
                Event::note(0, NoteEvent::on(67, 1.0).with_id(2)),
                Event::note_expression(0, NoteRef::id(1), NoteExpressionKind::Pitch, 2.0),
            ],
        );
        let mut d = Decoder::new();
        let mut decoded = Vec::new();
        for b in sent {
            d.midi1(0, b[0], b[1], b[2], &mut |e| decoded.push(e));
        }
        let ons: Vec<_> = decoded
            .iter()
            .filter_map(|e| e.as_note().filter(|n| n.kind == NoteKind::On))
            .collect();
        assert_eq!(ons.len(), 2);
        assert_ne!(
            ons[0].channel, ons[1].channel,
            "each note on its own member channel"
        );
        let bends: Vec<_> = decoded
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::NoteExpression(x) => Some((x.note.note_id, x.value)),
                _ => None,
            })
            .collect();
        assert_eq!(bends.len(), 1);
        assert_eq!(bends[0].0, ons[0].note_id, "only C4 bends");
        assert!((bends[0].1 - 2.0).abs() < 48.0 / 8191.0);
        assert_eq!(out.uncarried, 0);
    }

    #[test]
    fn plain_midi_output_carries_high_resolution_velocity() {
        let velocity = 0.54321;
        let mut out = MidiOut::new(None);
        let sent = bytes(&mut out, &[Event::note(0, NoteEvent::on(60, velocity))]);
        assert_eq!(sent[0][0..2], [0xB0, 88]);
        assert_eq!(sent[1][0], 0x90);
        let mut decoder = Decoder::new();
        let mut decoded = Vec::new();
        for b in sent {
            decoder.midi1(0, b[0], b[1], b[2], &mut |e| decoded.push(e));
        }
        let actual = decoded
            .iter()
            .find_map(|e| e.as_note().map(|n| n.velocity))
            .unwrap();
        assert!((actual - velocity).abs() <= 1.0 / 16_383.0);
    }
}
