//! Handing processors and delay lines from the old schedule to the new one.

use super::Schedule;
use crate::NodeId;

impl Schedule {
    /// Move every processor and PDC delay line named in this schedule's
    /// transfer lists out of `old` and into `self`, with pending events
    /// and idle counters. Moves boxes only: never allocates or frees.
    /// Returns the first node handed a processor that has panicked.
    ///
    /// # Safety
    /// No other thread touches either schedule's slots during the call
    /// (worker 0 between blocks, after workers left the old schedule), and
    /// `old` is the schedule this one was compiled against.
    pub(crate) unsafe fn adopt_from(&self, old: &Schedule) -> Option<NodeId> {
        debug_assert_eq!(self.prev_generation, old.generation);
        let mut faulted = None;
        for &(n, o) in self.transfers.iter() {
            // SAFETY: exclusive by the caller contract; indices come from
            // the compiler's layout of `old`.
            let (ns, os) = unsafe {
                (
                    &mut *self.slots[n as usize].ptr(),
                    &mut *old.slots[o as usize].ptr(),
                )
            };
            ns.processor = os.processor.take();
            ns.faulted = os.faulted;
            if ns.faulted && faulted.is_none() {
                faulted = self.node_of(n);
            }
            ns.quiet = os.quiet;
            ns.hushed = os.hushed;
            ns.seen = os.seen;
            for e in os.events.drain(..) {
                ns.push_event(e);
            }
        }
        for &(n, o) in self.delay_transfers.iter() {
            // SAFETY: as above.
            let (nd, od) = unsafe {
                (
                    &mut *self.delays[n as usize].ptr(),
                    &mut *old.delays[o as usize].ptr(),
                )
            };
            nd.delay = od.delay.take();
            if let Some(d) = nd.delay.as_mut() {
                d.set_delay(nd.amount as usize);
            }
            nd.quiet = if od.amount == nd.amount { od.quiet } else { 0 };
        }
        faulted
    }
}
