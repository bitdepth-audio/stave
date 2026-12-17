//! Moving an engine to a new device: new rate and block size, new
//! worker hooks. Both run off the audio thread while no stream drives
//! the engine (`&mut self` guarantees no `process` call is in flight).

use std::time::Duration;

use super::AudioEngine;
use crate::schedule::Arena;
use crate::ThreadHooks;

impl AudioEngine {
    /// Re-target the engine at `sample_rate` with blocks up to
    /// `max_block` frames.
    ///
    /// Adopts every schedule and command already sent, then re-prepares
    /// every processor of the running schedule and resizes its buffers.
    /// Later compiles (`EngineHandle::submit`) use the new values; a
    /// submit racing this call waits for it. Allocates. If a processor's
    /// latency changed, [`crate::EngineHandle::latency_changed`] turns
    /// true until the next submit, which recomputes PDC with it.
    pub fn reconfigure(&mut self, sample_rate: f64, max_block: usize) {
        let max_block = max_block.max(1);
        self.settle_flight();
        self.guard.reset(sample_rate);
        let shared = self.compile_env.clone();
        let mut st = shared.lock();
        loop {
            self.intake(self.max_block);
            if self.commands.is_empty() {
                break;
            }
            // The retirement ring is full; the collector drains it.
            std::thread::sleep(Duration::from_millis(1));
        }
        st.current.sample_rate = sample_rate;
        st.current.max_block = max_block;
        self.sample_rate = sample_rate;
        self.max_block = max_block;
        let Some(s) = self.current.as_deref_mut() else {
            return;
        };
        let ptr = std::ptr::from_mut(s);
        if let Some(p) = &self.pool {
            // Idle workers may hold `&Schedule`; take it away while the
            // schedule is mutated.
            p.shared.publish(std::ptr::null_mut());
        }
        s.arena = Arena::new(s.arena.buffers(), max_block);
        for &(id, slot) in s.index.iter() {
            // SAFETY: no block runs and no worker can see the schedule.
            let ns = unsafe { &mut *s.slots[slot as usize].ptr() };
            // A processor that panicked is never called again.
            let Some(p) = ns.processor.as_mut().filter(|_| !ns.faulted) else {
                continue;
            };
            p.prepare(sample_rate, max_block);
            let latency = p.latency();
            if latency != ns.latency {
                ns.latency = latency;
                st.latency.insert(id, latency);
            }
        }
        if let Some(p) = &self.pool {
            p.shared.publish(ptr);
        }
    }

    /// Run `hooks.on_worker_start` again on every pool worker and return
    /// once each has. A worker leaves whatever its previous hook set up
    /// only if the hook does so itself (the CoreAudio worker setup drops
    /// its old workgroup membership before joining the new one).
    pub fn rehook(&mut self, hooks: ThreadHooks) {
        self.settle_flight();
        if let Some(p) = &self.pool {
            p.shared.rehook(hooks.on_worker_start);
        }
    }

    /// Sample rate the engine runs at.
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Largest block one `process` step renders.
    pub fn max_block(&self) -> usize {
        self.max_block
    }
}
