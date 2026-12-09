//! Keeping the input port connected to every source as they come and go.
//!
//! Lives on the service thread (`service.rs`): CoreMIDI calls
//! `notify_proc` there on setup changes, and `sync` connects sources that appeared and
//! forgets ones that left, so a replugged keyboard connects again.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

use super::ffi::midi::*;
use super::receive::SourceState;
use super::sources::{endpoints, unique_id};
use crate::source::SourceStatus;

/// The client's notify refcon.
pub(super) struct Hub {
    port: MIDIPortRef,
    /// One decoder state per unique ID ever connected, kept (not freed)
    /// when a source leaves: the receive thread may still hold its
    /// pointer, and a replug reuses it. Freed with the hub, after the
    /// port is gone.
    states: HashMap<u32, Box<SourceState>>,
    connected: HashSet<u32>,
    /// Forced MPE zones by source, for sources not seen yet.
    mpe: HashMap<u32, u8>,
}

impl Hub {
    pub(super) fn new() -> Self {
        Self {
            port: 0,
            states: HashMap::new(),
            connected: HashSet::new(),
            mpe: HashMap::new(),
        }
    }

    /// Force a lower MPE zone of `members` channels on source `id` (0:
    /// follow the controller), now or when it connects.
    pub(super) fn set_mpe(&mut self, id: u32, members: u8) {
        self.mpe.insert(id, members);
        if let Some(s) = self.states.get(&id) {
            s.set_mpe(members);
        }
    }

    /// The connected sources' status.
    pub(super) fn statuses(&self) -> Vec<SourceStatus> {
        let mut v: Vec<SourceStatus> = self
            .connected
            .iter()
            .filter_map(|id| self.states.get(id).map(|s| s.status()))
            .collect();
        v.sort_by_key(|s| s.id);
        v
    }

    pub(super) fn set_port(&mut self, port: MIDIPortRef) {
        self.port = port;
    }

    /// Connects every source not yet connected; forgets departed ones.
    pub(super) fn sync(&mut self) {
        let present: Vec<(MIDIEndpointRef, u32)> = endpoints().map(|e| (e, unique_id(e))).collect();
        self.connected
            .retain(|id| present.iter().any(|&(_, p)| p == *id));
        for (e, id) in present {
            if self.connected.contains(&id) {
                continue;
            }
            let state = self.states.entry(id).or_insert_with(|| {
                Box::new(SourceState::new(
                    id,
                    self.mpe.get(&id).copied().unwrap_or(0),
                ))
            });
            let refcon = &**state as *const SourceState as *mut c_void;
            // SAFETY: `port` and `e` are live refs; disconnecting first
            // makes a connect idempotent should CoreMIDI have kept an old
            // connection. `refcon` outlives the port (see `states`).
            let status = unsafe {
                MIDIPortDisconnectSource(self.port, e);
                MIDIPortConnectSource(self.port, e, refcon)
            };
            if status == 0 {
                self.connected.insert(id);
            }
        }
    }
}

/// `MIDINotifyProc`: re-syncs on any change to the set of objects.
pub(super) extern "C" fn notify_proc(msg: *const MIDINotification, hub: *mut c_void) {
    // SAFETY: CoreMIDI passes a valid notification for the call.
    let id = unsafe { (*msg).messageID };
    if [
        kMIDIMsgSetupChanged,
        kMIDIMsgObjectAdded,
        kMIDIMsgObjectRemoved,
    ]
    .contains(&id)
    {
        // SAFETY: the client was created with a `Hub` refcon that outlives
        // it, and notifications, setup and teardown all run on the
        // service thread, so nothing else touches the hub now.
        unsafe { (*(hub as *mut Hub)).sync() };
    }
}
