//! Returning every processor to a fresh start before an offline render.
//! Runs off the audio thread while no stream drives the engine
//! (`&mut self` guarantees no `process` call is in flight).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;

use super::AudioEngine;
use crate::Fault;

impl AudioEngine {
    /// Make the next block play as the first a fresh graph would: every
    /// processor of the running schedule is [reset](crate::Processor::reset),
    /// every node's idle counters are cleared (so each runs from the first
    /// block, as a fresh node does), and every PDC delay line reads as
    /// silence.
    ///
    /// Adopts every schedule and command already sent first, so the reset
    /// reaches the graph and transport the next block plays; events sent
    /// for nodes are kept for that block. A processor that has panicked
    /// is skipped; one that panics in `reset` is faulted and blamed as a
    /// panic in `process` is. Never allocates beyond what intake does.
    pub fn reset(&mut self) {
        loop {
            self.intake(self.max_block);
            if self.commands.is_empty() {
                break;
            }
            // The retirement ring is full; the collector drains it.
            std::thread::sleep(Duration::from_millis(1));
        }
        let Some(s) = self.current.as_deref_mut() else {
            return;
        };
        let ptr = std::ptr::from_mut(s);
        if let Some(p) = &self.pool {
            // Idle workers may hold `&Schedule`; take it away while the
            // schedule is mutated.
            p.shared.publish(std::ptr::null_mut());
        }
        for &(id, slot) in s.index.iter() {
            // SAFETY: no block runs and no worker can see the schedule.
            let ns = unsafe { &mut *s.slots[slot as usize].ptr() };
            ns.quiet = 0;
            ns.hushed = 0;
            // A processor that panicked is never called again.
            let Some(p) = ns.processor.as_mut().filter(|_| !ns.faulted) else {
                continue;
            };
            if catch_unwind(AssertUnwindSafe(|| p.reset())).is_err() {
                ns.faulted = true;
                self.fault.raise(Fault::Node(id));
            }
        }
        for d in s.delays.iter() {
            // SAFETY: as above.
            let ds = unsafe { &mut *d.ptr() };
            if let Some(line) = ds.delay.as_mut() {
                line.clear();
            }
            ds.quiet = 0;
        }
        if let Some(p) = &self.pool {
            p.shared.publish(ptr);
        }
    }
}
