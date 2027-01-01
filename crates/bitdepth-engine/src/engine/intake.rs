//! Block-boundary intake: draining commands and swapping schedules.

use super::collector::Retired;
use super::command::{Command, TransportCommand};
use super::AudioEngine;
use crate::{Event, EventKind, Fault, NodeId, Schedule};

impl AudioEngine {
    /// Apply every queued command, in order. Event frames are clamped
    /// into the first block of `first_block` frames. Stops early (leaving
    /// the rest for the next callback) if the retirement ring is full, so
    /// a retired schedule never has to be freed here.
    pub(super) fn intake(&mut self, first_block: usize) {
        let last_frame = first_block.saturating_sub(1) as u32;
        while !self.retire.is_full() {
            let Some(cmd) = self.commands.pop() else {
                break;
            };
            match cmd {
                Command::Schedule(s) => self.adopt(s),
                Command::Event { node, event } => self.deliver(
                    node,
                    Event {
                        frame: event.frame.min(last_frame),
                        ..event
                    },
                ),
                Command::Transport(t) => self.apply_transport(t),
                Command::Harmony(harmony) => {
                    let old = std::mem::replace(&mut self.harmony, harmony);
                    if let Err(old) = self.retire.push(Retired::Harmony { _lane: old }) {
                        // Intake checked capacity before removing this command.
                        std::mem::forget(old);
                    }
                }
            }
        }
        if std::mem::take(&mut self.notes_off) {
            self.all_notes_off();
        }
    }

    /// Swap in `new`: publish it, wait for workers to leave the old one,
    /// hand processors across, and send the old one to the collector.
    /// A standing fault is lowered, or moved to a processor that has
    /// panicked and was handed to `new`. When it is lowered, the notes
    /// sent while nothing ran are dropped (they would all start at once)
    /// and the ones left sounding are stopped; other events, parameter
    /// changes among them, are kept.
    fn adopt(&mut self, new: Box<Schedule>) {
        if let Some(p) = &self.pool {
            p.shared
                .publish(std::ptr::from_ref::<Schedule>(&new).cast_mut());
        }
        let old = self.current.take();
        let cur = self.current.insert(new);
        let Some(old) = old else {
            return;
        };
        let faulted = (cur.prev_generation == old.generation)
            // SAFETY: between blocks, after `publish` saw no worker inside.
            .then(|| unsafe { cur.adopt_from(&old) })
            .flatten();
        if self.fault.raised() {
            if faulted.is_none() {
                for slot in cur.slots.iter() {
                    // SAFETY: between blocks worker 0 owns every slot.
                    let events = unsafe { &mut (*slot.ptr()).events };
                    events.retain(|e| !matches!(e.kind, EventKind::NoteOn { .. }));
                }
                self.notes_off = true;
            }
            self.fault.put(faulted.map(Fault::Node));
        }
        if let Err(old) = self.retire.push(Retired::Schedule { _schedule: old }) {
            // Unreachable: intake checks for room first. Leak rather than
            // free on the audio thread.
            std::mem::forget(old);
        }
    }

    fn deliver(&mut self, node: NodeId, event: Event) {
        let Some(s) = self.current.as_deref() else {
            return;
        };
        if let Some(slot) = s.slot_of(node) {
            // SAFETY: between blocks worker 0 owns every slot.
            unsafe { (*s.slots[slot as usize].ptr()).push_event(event) };
        }
    }

    fn apply_transport(&mut self, t: TransportCommand) {
        match t {
            TransportCommand::Play => self.transport.playing = true,
            TransportCommand::Stop => {
                self.transport.playing = false;
                self.notes_off = true;
            }
            TransportCommand::Locate(pos) => {
                self.transport.position = pos;
                self.notes_off = true;
            }
            TransportCommand::Tempo(bpm) => self.transport.tempo = bpm,
            TransportCommand::Loop(region) => {
                if region.is_none_or(|(start, end)| start < end) {
                    self.transport.loop_region = region;
                }
            }
        }
    }
}
