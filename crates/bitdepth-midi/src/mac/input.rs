//! [`Input`]: one CoreMIDI client and input port connected to every source.
//!
//! API choice: the legacy `MIDIClientCreate` / `MIDIInputPortCreate`
//! (MIDI 1.0 byte stream in `MIDIPacketList`s). Deprecated since macOS 11
//! but fully supported on macOS 14 and 15, and its callbacks are plain C
//! function pointers; the UMP `...WithProtocol` / `...WithBlock` API needs
//! Objective-C blocks, which raw FFI would have to build by hand, and
//! would hand us UMP words to translate back to MIDI 1.0 anyway.
//!
//! The client is created, notified and disposed on the service thread
//! (`service.rs`), so hot-plug handling and teardown never race.

use super::cf_string::CfString;
use super::check;
use super::ffi::midi::*;
use super::hub::{notify_proc, Hub};
use super::read_proc::read_proc;
use super::service::service;
use crate::channel::{channel, Receiver, Sink};
use crate::port::Port;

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
    port_state: *mut Port<Sink>,
}

// SAFETY: the pointers are only dereferenced on the service thread
// (notifications, setup, teardown); `Input` merely carries them there.
unsafe impl Send for Session {}

impl Input {
    /// Creates the client and port, connects every current source, and
    /// follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        let (port, receiver) = channel();
        let session = service()?.call(move || {
            let port_state = Box::into_raw(Box::new(port));
            let hub = Box::into_raw(Box::new(Hub::new()));
            let mut s = Session {
                client: 0,
                port: 0,
                hub,
                port_state,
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
    // SAFETY: `port_state` outlives the port (freed only after disposal);
    // `port` is a valid out-pointer.
    let status = unsafe {
        MIDIInputPortCreate(
            s.client,
            port_name.as_ptr(),
            read_proc,
            s.port_state.cast(),
            &mut s.port,
        )
    };
    if let Err(e) = check(status, "MIDIInputPortCreate") {
        // SAFETY: `client` was just created and is disposed once.
        unsafe { MIDIClientDispose(s.client) };
        return Err(e);
    }
    // SAFETY: `hub` is live; notifications for the new client run on this
    // same thread, so none is running now.
    unsafe { (*s.hub).set_port(s.port) };
    Ok(())
}
