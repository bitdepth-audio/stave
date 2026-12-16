//! An input's sources, shared by its backend (which connects and
//! disconnects them, on its own thread) and the caller (who forces MPE
//! zones and reads statuses): one [`SourceState`] per source ID.
//!
//! A state outlives its connection: kept for the input's life, so a
//! replugged source reads on where it left off and keeps its forced
//! zone, and a system thread still holding the state's pointer (CoreMIDI
//! may call back once more) never finds it freed. Never touched on a
//! MIDI thread: those hold their state directly.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::source::SourceStatus;
use crate::source_state::SourceState;

/// The sources an input has connected.
#[derive(Default)]
pub(crate) struct Sources {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Every source ever connected, by ID, and whether it is now.
    states: BTreeMap<u32, (Arc<SourceState>, bool)>,
    /// Forced zones, by source ID, for sources not connected yet too.
    forced: BTreeMap<u32, u8>,
}

impl Sources {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Nothing panics while holding it; a poisoned lock is still whole.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Source `id` is connected: its state, the one it had before if it
    /// was connected earlier, else a new one with its forced zone.
    pub(crate) fn connect(&self, id: u32) -> Arc<SourceState> {
        let mut inner = self.lock();
        let members = inner.forced.get(&id).copied().unwrap_or(0);
        let entry = inner
            .states
            .entry(id)
            .or_insert_with(|| (Arc::new(SourceState::new(id, members)), false));
        entry.1 = true;
        entry.0.clone()
    }

    /// Source `id` is no longer connected (its state is kept).
    pub(crate) fn disconnect(&self, id: u32) {
        if let Some(entry) = self.lock().states.get_mut(&id) {
            entry.1 = false;
        }
    }

    /// Force a lower MPE zone of `members` channels on source `id` (0:
    /// follow the controller), now and whenever it connects.
    pub(crate) fn set_mpe(&self, id: u32, members: u8) {
        let mut inner = self.lock();
        inner.forced.insert(id, members.min(15));
        if let Some((state, _)) = inner.states.get(&id) {
            state.set_mpe(members);
        }
    }

    /// The connected sources' statuses, by ID.
    pub(crate) fn statuses(&self) -> Vec<SourceStatus> {
        self.lock()
            .states
            .values()
            .filter(|(_, connected)| *connected)
            .map(|(state, _)| state.status())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reconnected_source_keeps_its_state_and_only_connected_ones_report() {
        let sources = Sources::default();
        let a = sources.connect(5);
        sources.connect(2);
        assert_eq!(
            sources.statuses().iter().map(|s| s.id).collect::<Vec<_>>(),
            [2, 5]
        );
        sources.disconnect(5);
        assert_eq!(
            sources.statuses().iter().map(|s| s.id).collect::<Vec<_>>(),
            [2]
        );
        assert!(Arc::ptr_eq(&a, &sources.connect(5)));
    }

    #[test]
    fn a_forced_zone_holds_before_and_after_a_source_connects() {
        let sources = Sources::default();
        sources.set_mpe(9, 15);
        assert!(sources.connect(9).status().forced);
        sources.set_mpe(9, 0);
        assert!(!sources.statuses()[0].forced);
        sources.set_mpe(9, 40);
        assert!(sources.statuses()[0].forced, "clamped to 15");
    }
}
