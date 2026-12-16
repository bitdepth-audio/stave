//! Keeping the input port connected to every source as they come and go.
//!
//! Lives on the service thread (`service.rs`): CoreMIDI calls
//! `notify_proc` there on setup changes, and `sync` connects sources that appeared and
//! forgets ones that left ([`hotplug::diff`]), so a replugged keyboard connects again.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

use super::conn::Conn;
use super::ffi::midi::*;
use super::sources::{endpoints, source};
use crate::hotplug;
use crate::port::{Deliver, Port, Wanted};
use crate::registry::Sources;

/// The client's notify refcon.
pub(super) struct Hub {
    wanted: Wanted,
    port: MIDIPortRef,
    /// The port the connections deliver through (the input's).
    deliver: *const Port<Deliver>,
    sources: Arc<Sources>,
    /// One connection refcon per unique ID ever connected, kept (not
    /// freed) when a source leaves: the receive thread may still hold
    /// its pointer, and a replug reuses it. Freed with the hub, after
    /// the port is gone.
    conns: HashMap<u32, Box<Conn>>,
    /// The unique ID of each connected source: its key and its source ID.
    connected: Vec<u32>,
}

impl Hub {
    pub(super) fn new(
        wanted: Wanted,
        deliver: *const Port<Deliver>,
        sources: Arc<Sources>,
    ) -> Self {
        Self {
            wanted,
            port: 0,
            deliver,
            sources,
            conns: HashMap::new(),
            connected: Vec::new(),
        }
    }

    pub(super) fn set_port(&mut self, port: MIDIPortRef) {
        self.port = port;
    }

    /// Connects every wanted source not yet connected; forgets departed
    /// ones (CoreMIDI has already dropped their connections). A source
    /// that will not connect is tried again at the next sync.
    pub(super) fn sync(&mut self) {
        let endpoints: Vec<(MIDIEndpointRef, u32)> = endpoints()
            .map(|e| (e, source(e)))
            .filter(|(_, source)| (self.wanted)(source))
            .map(|(e, source)| (e, source.id))
            .collect();
        let present: Vec<(u32, u32)> = endpoints.iter().map(|&(_, id)| (id, id)).collect();
        let held: Vec<(Option<u32>, u32)> =
            self.connected.iter().map(|&id| (Some(id), id)).collect();
        let plan = hotplug::diff(&present, &held);
        for &n in plan.close.iter().rev() {
            self.sources.disconnect(self.connected.remove(n));
        }
        for (n, id) in plan.open {
            let e = endpoints[n].0;
            let state = self.sources.connect(id);
            let deliver = self.deliver;
            let conn = self
                .conns
                .entry(id)
                .or_insert_with(|| Box::new(Conn { deliver, state }));
            let refcon = &**conn as *const Conn as *mut c_void;
            // SAFETY: `port` and `e` are live refs; disconnecting first
            // makes a connect idempotent should CoreMIDI have kept an old
            // connection. `refcon` outlives the port (see `conns`).
            let status = unsafe {
                MIDIPortDisconnectSource(self.port, e);
                MIDIPortConnectSource(self.port, e, refcon)
            };
            if status == 0 {
                self.connected.push(id);
            } else {
                self.sources.disconnect(id);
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
