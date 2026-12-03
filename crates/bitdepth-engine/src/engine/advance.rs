//! Moving the transport between blocks, wrapping at the loop end.

use std::sync::atomic::Ordering;

use super::AudioEngine;
use crate::{Event, EventKind};

impl AudioEngine {
    /// The length of the next block of at most `frames` frames: cut at the
    /// loop end so no block crosses it.
    pub(super) fn next_block(&self, frames: usize) -> usize {
        self.transport.until_wrap(frames)
    }

    /// Move the transport past a block of `n` frames (from `next_block`).
    /// A loop wrap sends `AllNotesOff` at the first frame of the next
    /// block, as a locate does.
    pub(super) fn advance(&mut self, n: usize) {
        if self.transport.advance(n) {
            self.all_notes_off();
        }
    }

    /// Publish the transport position for [`super::EngineHandle::position`].
    pub(super) fn publish_position(&self) {
        self.position
            .store(self.transport.position, Ordering::Relaxed);
    }

    /// Put `AllNotesOff` first in every node's events for the next block.
    /// A node whose event list is full misses it (never allocates).
    pub(super) fn all_notes_off(&mut self) {
        let Some(s) = self.current.as_deref() else {
            return;
        };
        for slot in s.slots.iter() {
            // SAFETY: between blocks worker 0 owns every slot.
            let ns = unsafe { &mut *slot.ptr() };
            if ns.events.len() < ns.events.capacity() {
                ns.events.insert(0, Event::new(0, EventKind::AllNotesOff));
            }
        }
    }
}
