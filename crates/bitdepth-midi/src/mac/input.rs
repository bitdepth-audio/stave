//! [`Input`]: one CoreMIDI client and input port connected to every source.
//!
//! The port speaks MIDI 2.0 (`MIDIInputPortCreateWithProtocol`,
//! `kMIDIProtocol_2_0`, macOS 11): CoreMIDI hands every source over as
//! Universal MIDI Packets, upconverting MIDI 1.0 sources, so one reader
//! (stave-core's UMP parser, through each source's MPE decoder) takes
//! 16-bit velocities, 32-bit controllers, per-note pitch bend and
//! controllers and the note-on pitch attribute as well as MPE. Its
//! receive callback is a block, built by hand (`mac/block.rs`).
//!
//! The client is created, notified and disposed on the service thread
//! (`service.rs`), so hot-plug handling and teardown never race.

use super::block::ReceiveBlock;
use super::cf_string::CfString;
use super::check;
use super::ffi::midi::*;
use super::hub::{notify_proc, Hub};
use super::receive::PortState;
use super::service::service;
use crate::channel::{channel, Receiver};
use crate::source::SourceStatus;

/// Live MIDI input from every source. Dropping it disconnects and stops
/// delivery; the [`Receiver`] then just stays empty.
pub struct Input {
    session: Session,
}

/// The CoreMIDI objects and the refcons they point at. Owned by `Input`
/// but only touched on the service thread.
struct Session {
    client: MIDIClientRef,
    port: MIDIPortRef,
    hub: *mut Hub,
    port_state: *mut PortState,
    block: *mut ReceiveBlock,
}

// SAFETY: the pointers are only dereferenced on the service thread
// (notifications, setup, teardown); `Input` merely carries them there.
unsafe impl Send for Session {}

impl Input {
    /// Creates the client and port, connects every current source, and
    /// follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        let (sink, receiver) = channel();
        let session = service()?.call(move || {
            let port_state = Box::into_raw(Box::new(PortState::new(sink)));
            let hub = Box::into_raw(Box::new(Hub::new()));
            let block = Box::into_raw(ReceiveBlock::new(port_state));
            let mut s = Session {
                client: 0,
                port: 0,
                hub,
                port_state,
                block,
            };
            match create(&mut s) {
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
        Ok((Input { session }, receiver))
    }

    /// Force source `id` (a [`crate::Source::id`]) to an MPE lower zone
    /// of `members` member channels, for a controller that sends no MPE
    /// configuration message; 0 follows the controller again. Notes
    /// sounding on the channels it touches are released.
    pub fn set_mpe(&self, id: u32, members: u8) -> Result<(), String> {
        let hub = HubPtr(self.session.hub);
        service()?.call(move || {
            let hub = hub;
            // SAFETY: the hub is live (freed only when the input drops)
            // and touched only on this, the service thread.
            unsafe { (*hub.0).set_mpe(id, members) }
        });
        Ok(())
    }

    /// Every connected source's MPE zones and unsupported-packet count.
    pub fn statuses(&self) -> Vec<SourceStatus> {
        let hub = HubPtr(self.session.hub);
        let Ok(svc) = service() else {
            return Vec::new();
        };
        svc.call(move || {
            let hub = hub;
            // SAFETY: as in `set_mpe`.
            unsafe { (*hub.0).statuses() }
        })
    }
}

/// The hub's pointer, carried to the service thread.
#[derive(Clone, Copy)]
struct HubPtr(*mut Hub);
// SAFETY: dereferenced only on the service thread (see `Session`).
unsafe impl Send for HubPtr {}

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
        drop(unsafe {
            (
                Box::from_raw(self.hub),
                Box::from_raw(self.port_state),
                Box::from_raw(self.block),
            )
        });
    }
}

/// Creates the client (notifying `s.hub`) and the input port (pushing via
/// `s.port_state`), and hands the port to the hub.
fn create(s: &mut Session) -> Result<(), String> {
    let name = CfString::new("Bitdepth");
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
    let port_name = CfString::new("Bitdepth Input");
    // SAFETY: the block and the `port_state` it carries outlive the port
    // (freed only after disposal); `port` is a valid out-pointer.
    let status = unsafe {
        MIDIInputPortCreateWithProtocol(
            s.client,
            port_name.as_ptr(),
            kMIDIProtocol_2_0,
            &mut s.port,
            (*s.block).as_ptr(),
        )
    };
    if let Err(e) = check(status, "MIDIInputPortCreateWithProtocol") {
        // SAFETY: `client` was just created and is disposed once.
        unsafe { MIDIClientDispose(s.client) };
        return Err(e);
    }
    // SAFETY: `hub` is live; notifications for the new client run on this
    // same thread, so none is running now.
    unsafe { (*s.hub).set_port(s.port) };
    Ok(())
}
