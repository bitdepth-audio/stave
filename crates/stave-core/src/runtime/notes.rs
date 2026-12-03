//! The wrappers' musical input, one way for every format: events
//! collected into the block's fixed array by an [`EventWriter`], which
//! keeps a plugin from ever seeing a note expression it did not declare,
//! and MIDI (1.0 bytes or UMP) read through the instance's
//! [`mpe::Decoder`](crate::mpe::Decoder). What is left out is counted,
//! for [`ProcessFault`](crate::diagnostics::ProcessFault)s.

use crate::event::{Event, EventKind};
use crate::mpe::Decoder;
use crate::note_expression::NoteExpressionKind;

/// One block's events, written into a wrapper's fixed array.
pub struct EventWriter<'a> {
    dst: &'a mut [Event],
    declared: &'static [NoteExpressionKind],
    written: usize,
    /// No room left.
    pub dropped: u32,
    /// A note expression of a kind the plugin does not declare.
    pub undeclared: u32,
    /// MIDI the decoder had no place for.
    pub unplayable: u32,
}

impl<'a> EventWriter<'a> {
    /// Writing into `dst`, for a plugin playing the `declared` kinds.
    pub fn new(dst: &'a mut [Event], declared: &'static [NoteExpressionKind]) -> Self {
        Self {
            dst,
            declared,
            written: 0,
            dropped: 0,
            undeclared: 0,
            unplayable: 0,
        }
    }

    /// `event`, if the plugin plays it and there is room; counted
    /// otherwise.
    pub fn push(&mut self, event: Event) {
        if let EventKind::NoteExpression(x) = event.kind {
            if !self.declared.contains(&x.kind) {
                self.undeclared = self.undeclared.saturating_add(1);
                return;
            }
        }
        match self.dst.get_mut(self.written) {
            Some(slot) => {
                *slot = event;
                self.written += 1;
            }
            None => self.dropped = self.dropped.saturating_add(1),
        }
    }

    /// A MIDI 1.0 channel message at `frame`, through `decoder`.
    pub fn midi1(&mut self, decoder: &mut Decoder, frame: usize, bytes: [u8; 3]) {
        decoder.midi1(frame, bytes[0], bytes[1], bytes[2], &mut |e| self.push(e));
        self.unplayable = self.unplayable.saturating_add(decoder.take_unsupported());
    }

    /// Every UMP packet in `words` at `frame`, through `decoder`.
    pub fn ump(&mut self, decoder: &mut Decoder, frame: usize, mut words: &[u32]) {
        while !words.is_empty() {
            let used = decoder.ump(frame, words, &mut |e| self.push(e)).max(1);
            words = &words[used.min(words.len())..];
        }
        self.unplayable = self.unplayable.saturating_add(decoder.take_unsupported());
    }

    /// Events written so far.
    pub fn len(&self) -> usize {
        self.written
    }

    pub fn is_empty(&self) -> bool {
        self.written == 0
    }
}

/// MIDI that arrives between blocks (an Audio Unit's
/// `MusicDeviceMIDIEvent`), decoded and queued for the next one: a fixed
/// array of `N` events, the decoder, and the counts of what was left
/// out. Never allocates after it is made.
pub struct MidiQueue<const N: usize> {
    events: [Event; N],
    len: usize,
    decoder: Box<Decoder>,
    /// No room left.
    pub dropped: u32,
    /// A note expression the plugin does not declare.
    pub undeclared: u32,
    /// MIDI the decoder had no place for.
    pub unplayable: u32,
}

impl<const N: usize> Default for MidiQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> MidiQueue<N> {
    pub fn new() -> Self {
        let none = Event::note(
            0,
            crate::event::NoteEvent {
                kind: crate::event::NoteKind::Choke,
                ..crate::event::NoteEvent::on(-1, 0.0)
            },
        );
        Self {
            events: [none; N],
            len: 0,
            decoder: Box::new(Decoder::new()),
            dropped: 0,
            undeclared: 0,
            unplayable: 0,
        }
    }

    /// One MIDI 1.0 message at `frame`, for a plugin playing `declared`.
    pub fn midi1(&mut self, frame: usize, bytes: [u8; 3], declared: &'static [NoteExpressionKind]) {
        self.write(declared, |out, decoder| out.midi1(decoder, frame, bytes));
    }

    /// The UMP packets in `words` at `frame`.
    pub fn ump(&mut self, frame: usize, words: &[u32], declared: &'static [NoteExpressionKind]) {
        self.write(declared, |out, decoder| out.ump(decoder, frame, words));
    }

    fn write(
        &mut self,
        declared: &'static [NoteExpressionKind],
        f: impl FnOnce(&mut EventWriter<'_>, &mut Decoder),
    ) {
        let mut out = EventWriter::new(&mut self.events[self.len..], declared);
        f(&mut out, &mut self.decoder);
        self.len += out.len();
        self.dropped = self.dropped.saturating_add(out.dropped);
        self.undeclared = self.undeclared.saturating_add(out.undeclared);
        self.unplayable = self.unplayable.saturating_add(out.unplayable);
    }

    /// The queued events into `dst`, each held inside a block of
    /// `frames`, ordered by frame (stable, in place); returns how many.
    /// The queue is empty after.
    pub fn take(&mut self, dst: &mut [Event], frames: usize) -> usize {
        let n = self.len.min(dst.len());
        self.dropped = self.dropped.saturating_add((self.len - n) as u32);
        for (d, e) in dst.iter_mut().zip(&self.events[..n]) {
            *d = Event {
                frame: e.frame.min(frames.saturating_sub(1)),
                ..*e
            };
        }
        self.len = 0;
        // In place and stable (the standard sort may allocate).
        for i in 1..n {
            let mut j = i;
            while j > 0 && dst[j - 1].frame > dst[j].frame {
                dst.swap(j - 1, j);
                j -= 1;
            }
        }
        n
    }

    /// Forget every queued event and every note the decoder tracks (a
    /// reset).
    pub fn reset(&mut self) {
        self.len = 0;
        self.decoder.reset();
    }

    /// The decoder (its zones, for tests and telemetry).
    pub fn decoder(&self) -> &Decoder {
        &self.decoder
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NoteEvent;
    use crate::note_expression::NoteRef;

    #[test]
    fn undeclared_kinds_and_overflow_are_counted_not_written() {
        let mut dst = [Event::note(0, NoteEvent::on(0, 0.0)); 2];
        let mut w = EventWriter::new(&mut dst, &[NoteExpressionKind::Pitch]);
        w.push(Event::note_expression(
            0,
            NoteRef::ANY,
            NoteExpressionKind::Timbre,
            1.0,
        ));
        w.push(Event::note_expression(
            1,
            NoteRef::ANY,
            NoteExpressionKind::Pitch,
            1.0,
        ));
        let mut d = Decoder::new();
        w.midi1(&mut d, 2, [0x90, 60, 100]);
        w.midi1(&mut d, 3, [0x90, 61, 100]);
        w.ump(&mut d, 4, &[0x4030_0102, 0, 0x1000_F800]);
        assert_eq!(
            (w.len(), w.dropped, w.undeclared, w.unplayable),
            (2, 1, 1, 1)
        );
        assert_eq!(dst[1].as_note().map(|n| n.key), Some(60));
    }

    #[test]
    fn a_queue_decodes_mpe_and_hands_it_over_in_frame_order() {
        let mut q = MidiQueue::<16>::new();
        let pitch: &'static [NoteExpressionKind] = &[NoteExpressionKind::Pitch];
        for (frame, bytes) in [
            (9, [0xB0, 101, 0]),
            (9, [0xB0, 100, 6]),
            (9, [0xB0, 6, 15]),
            (7, [0x92, 62, 100]),
            (8, [0xE2, 0x7F, 0x7F]),
            (8, [0xD2, 90, 0]),
        ] {
            q.midi1(frame, bytes, pitch);
        }
        assert_eq!(q.undeclared, 1, "pressure is not declared");
        let mut dst = [Event::note(0, NoteEvent::on(0, 0.0)); 16];
        let n = q.take(&mut dst, 8);
        let frames: Vec<usize> = dst[..n].iter().map(|e| e.frame).collect();
        assert!(
            frames.windows(2).all(|w| w[0] <= w[1]) && frames.iter().all(|&f| f < 8),
            "{frames:?}"
        );
        let pitch: Vec<f32> = dst[..n]
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::NoteExpression(x) => Some(x.value),
                _ => None,
            })
            .collect();
        assert_eq!(pitch, [48.0]);
        assert_eq!(q.take(&mut dst, 8), 0, "taken once");
        q.reset();
        assert_eq!(
            q.decoder().members(crate::mpe::Zone::Lower),
            0,
            "a reset forgets the zone"
        );
    }
}
