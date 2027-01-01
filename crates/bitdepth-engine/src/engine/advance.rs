//! Moving the transport between blocks, wrapping at the loop end.

use std::sync::atomic::Ordering;

use super::AudioEngine;
use crate::{Event, EventKind};
use stave_harmony::HarmonyContext;

impl AudioEngine {
    /// The length of the next block of at most `frames` frames: cut at the
    /// loop end so no block crosses it.
    pub(super) fn next_block(&self, frames: usize) -> usize {
        let mut next = self.transport.until_wrap(frames);
        if self.transport.playing {
            let position = self.transport.position;
            let i = self
                .harmony
                .partition_point(|(frame, _)| *frame <= position);
            if let Some((frame, _)) = self.harmony.get(i) {
                if *frame > position {
                    next = next.min(usize::try_from(*frame - position).unwrap_or(usize::MAX));
                }
            }
        }
        next
    }

    /// Harmony active at an absolute timeline frame. The binary search is
    /// outside processor work and costs no allocation or synchronization.
    pub(super) fn harmony_at(&self, position: u64) -> Option<HarmonyContext> {
        let i = self
            .harmony
            .partition_point(|(frame, _)| *frame <= position);
        i.checked_sub(1).map(|i| self.harmony[i].1)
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
