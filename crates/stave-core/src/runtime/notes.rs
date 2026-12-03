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
}
