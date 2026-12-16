//! [`Input`]: one CoreMIDI client and input port connected to every
//! wanted source.
//!
//! API choice, by what the caller takes:
//! - Messages: the legacy `MIDIInputPortCreate` (the MIDI 1.0 byte
//!   stream in `MIDIPacketList`s), deprecated since macOS 11 but fully
//!   supported on macOS 14 and 15, with a plain C read callback. The
//!   caller wants MIDI 1.0's bytes, so UMP would only be translated
//!   back.
//! - Events: `MIDIInputPortCreateWithProtocol` at MIDI 2.0, so CoreMIDI
//!   hands every source over as Universal MIDI Packets (a MIDI 1.0
//!   source's upconverted) and a MIDI 2.0 controller's 16-bit
//!   velocities, 32-bit controllers, per-note bend and controllers and
//!   the note-on pitch attribute reach the decoder whole. Its receive
//!   callback is a block, built by hand (`block.rs`).
//!
//! Either way each source's input goes through its shared state
//! (`crate::source_state`), as every backend's does.
//!
//! The client is created, notified and disposed on the service thread
//! (`service.rs`), so hot-plug handling and teardown never race.

use std::sync::Arc;

use super::block::receive_block;
use super::cf_string::CfString;
use super::check;
use super::ffi::midi::*;
use super::hub::{notify_proc, Hub};
use super::read_proc::read_proc;
use super::service::service;
use crate::port::{Deliver, Port, Wanted};
use crate::registry::Sources;

/// Live MIDI input from every wanted source. Dropping it disconnects
/// them, after which nothing more is delivered.
pub(crate) struct Input {
    session: Session,
}

/// The CoreMIDI objects and the refcons they point at. Owned by `Input`
/// but only touched on the service thread.
struct Session {
    client: MIDIClientRef,
    port: MIDIPortRef,
    hub: *mut Hub,
    port_state: *mut Port<Deliver>,
}

// SAFETY: the pointers are only dereferenced on the service thread
// (notifications, setup, teardown); `Input` merely carries them there.
unsafe impl Send for Session {}

impl Input {
    /// Creates the client `client` and its port, connects every wanted
    /// source there is, and follows hot-plug from then on.
    pub(crate) fn open(
        client: &str,
        wanted: Wanted,
        port: Port<Deliver>,
        sources: Arc<Sources>,
    ) -> Result<Input, String> {
        let client = client.to_string();
        // Nothing else has the port yet: the look cannot be refused.
        let mut events = false;
        port.with(0, |deliver| {
            events = deliver.takes_events();
            false
        });
        let session = service()?.call(move || {
            let port_state = Box::into_raw(Box::new(port));
            let hub = Box::into_raw(Box::new(Hub::new(wanted, port_state, sources)));
            let mut s = Session {
                client: 0,
                port: 0,
                hub,
                port_state,
            };
            match create(&mut s, &client, events) {
                Ok(()) => {
                    // SAFETY: `hub` is live and only used on this thread.
                    unsafe { (*hub).sync() };
                    Ok(s)
                }
                Err(e) => {
                    // SAFETY: nothing else refers to the objects `create`
                    // left behind (it disposes the client on failure).
                    unsafe { s.free() };
                    Err(e)
                }
            }
        })?;
        Ok(Input { session })
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let s = Session { ..self.session };
        let Ok(svc) = service() else { return };
        svc.call(move || {
            // SAFETY: both refs are live and disposed once. Disposing the
            // port ends its read callbacks and the client its
            // notifications (which run on this thread); only then are
            // the refcons freed.
            unsafe {
                MIDIPortDispose(s.port);
                MIDIClientDispose(s.client);
                s.free();
            }
        });
    }
}

impl Session {
    /// Frees the refcons.
    ///
    /// # Safety
    /// No client or port may still refer to them.
    unsafe fn free(self) {
        // SAFETY: both came from `Box::into_raw` and are freed once.
        drop(unsafe { (Box::from_raw(self.hub), Box::from_raw(self.port_state)) });
    }
}

/// Creates the client named `client` (notifying `s.hub`) and its input
/// port (MIDI 2.0 for an event input, else MIDI 1.0), and hands the
/// port to the hub. Each source's connection refcon (the hub's) names
/// `s.port_state`, where both callbacks deliver.
fn create(s: &mut Session, client: &str, events: bool) -> Result<(), String> {
    let name = CfString::new(client);
    // SAFETY: `hub` outlives the client (freed only after disposal);
    // `client` is a valid out-pointer.
    let status = unsafe {
        MIDIClientCreate(
            name.as_ptr(),
            Some(notify_proc),
            s.hub.cast(),
            &mut s.client,
        )
    };
    check(status, "MIDIClientCreate")?;
    let port_name = CfString::new(&format!("{client} Input"));
    // SAFETY: the connection refcons and the `port_state` they name
    // outlive the port (freed only after disposal); the block is a
    // static; `port` is a valid out-pointer.
    let (status, what) = unsafe {
        if events {
            let status = MIDIInputPortCreateWithProtocol(
                s.client,
                port_name.as_ptr(),
                kMIDIProtocol_2_0,
                &mut s.port,
                receive_block(),
            );
            (status, "MIDIInputPortCreateWithProtocol")
        } else {
            let status = MIDIInputPortCreate(
                s.client,
                port_name.as_ptr(),
                read_proc,
                s.port_state.cast(),
                &mut s.port,
            );
            (status, "MIDIInputPortCreate")
        }
    };
    if let Err(e) = check(status, what) {
        // SAFETY: `client` was just created and is disposed once.
        unsafe { MIDIClientDispose(s.client) };
        return Err(e);
    }
    // SAFETY: `hub` is live; notifications for the new client run on this
    // same thread, so none is running now.
    unsafe { (*s.hub).set_port(s.port) };
    Ok(())
}
