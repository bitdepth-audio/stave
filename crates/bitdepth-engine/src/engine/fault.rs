//! The engine's fault: a panic on the audio path, who it is blamed on,
//! and the one cell every thread reads it from.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use crate::NodeId;

/// Why an engine plays silence.
///
/// A panic leaves the state of what panicked unknown, and so everything
/// downstream of it: from the first one, nothing of the schedule runs.
/// The fault stands until a schedule that no longer holds the faulted
/// processor is adopted (its node gone from the graph, or given a new
/// processor). Events sent meanwhile are kept for the nodes that remain,
/// except note-ons, and every node is then sent `AllNotesOff`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// This node's processor panicked in `process`.
    Node(NodeId),
    /// A panic that is no processor's: the engine's own code.
    Engine,
}

const CLEAR: u8 = 0;
const ENGINE: u8 = 1;
const NODE: u8 = 2;
/// A node fault whose id is being written.
const NAMING: u8 = 3;

/// The engine's fault, shared by the audio side (which clears it), every
/// worker (which reads it before each cluster and raises it) and the
/// handle (which reports it).
pub(crate) struct FaultCell {
    state: AtomicU8,
    /// The node, while `state` is `NODE`.
    node: AtomicU64,
}

impl FaultCell {
    pub(crate) fn new() -> Self {
        Self {
            state: AtomicU8::new(CLEAR),
            node: AtomicU64::new(0),
        }
    }

    /// Whether a fault stands. Lock-free.
    #[inline]
    pub(crate) fn raised(&self) -> bool {
        self.state.load(Ordering::Acquire) != CLEAR
    }

    /// The fault that stands, if any.
    pub(crate) fn get(&self) -> Option<Fault> {
        loop {
            match self.state.load(Ordering::Acquire) {
                CLEAR => return None,
                ENGINE => return Some(Fault::Engine),
                NODE => return Some(Fault::Node(NodeId(self.node.load(Ordering::Acquire)))),
                // Two stores on the thread that caught the panic.
                _ => std::hint::spin_loop(),
            }
        }
    }

    /// Raise `fault` unless one already stands: of the panics of one
    /// block, the first is kept. Lock-free, never allocates.
    pub(crate) fn raise(&self, fault: Fault) {
        let claim = |as_state| {
            self.state
                .compare_exchange(CLEAR, as_state, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        };
        match fault {
            Fault::Engine => {
                claim(ENGINE);
            }
            Fault::Node(id) => {
                if claim(NAMING) {
                    self.node.store(id.0, Ordering::Release);
                    self.state.store(NODE, Ordering::Release);
                }
            }
        }
    }

    /// Replace whatever stands with `fault`. Worker 0 only, between
    /// blocks: nothing can be raising one.
    pub(crate) fn put(&self, fault: Option<Fault>) {
        match fault {
            None => self.state.store(CLEAR, Ordering::Release),
            Some(Fault::Engine) => self.state.store(ENGINE, Ordering::Release),
            Some(Fault::Node(id)) => {
                self.state.store(NAMING, Ordering::Release);
                self.node.store(id.0, Ordering::Release);
                self.state.store(NODE, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, FaultCell};
    use crate::NodeId;

    #[test]
    fn the_first_fault_raised_stands_until_cleared() {
        let cell = FaultCell::new();
        assert!(!cell.raised());
        assert_eq!(cell.get(), None);
        cell.raise(Fault::Node(NodeId(u64::MAX)));
        cell.raise(Fault::Engine);
        cell.raise(Fault::Node(NodeId(7)));
        assert!(cell.raised());
        assert_eq!(cell.get(), Some(Fault::Node(NodeId(u64::MAX))));
        cell.put(Some(Fault::Node(NodeId(7))));
        assert_eq!(cell.get(), Some(Fault::Node(NodeId(7))));
        cell.put(None);
        assert!(!cell.raised());
        assert_eq!(cell.get(), None);
        cell.raise(Fault::Engine);
        cell.raise(Fault::Node(NodeId(7)));
        assert_eq!(cell.get(), Some(Fault::Engine));
    }
}
