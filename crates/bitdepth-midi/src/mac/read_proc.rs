//! The CoreMIDI read callback: parse each packet and push to the ring.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use super::ffi::midi::MIDIPacketList;
use super::host_time::host_now;
use super::packets;
use crate::channel::Sink;
use crate::message::Message;
use crate::parser::Parser;

/// The port's refcon: the ring's producing end.
pub(super) struct PortState {
    sink: UnsafeCell<Sink>,
    /// Held while a callback runs. CoreMIDI calls one port's read proc
    /// from one thread, but the ring is single-producer, so a re-entrant
    /// or concurrent call drops its packets (counted) instead of racing.
    busy: AtomicBool,
    dropped: Arc<AtomicU64>,
}

/// A source connection's refcon: its unique ID and running-status state.
pub(super) struct SourceState {
    id: u32,
    parser: UnsafeCell<Parser>,
}

impl PortState {
    pub(super) fn new(sink: Sink) -> Self {
        let dropped = sink.dropped_counter();
        Self {
            sink: UnsafeCell::new(sink),
            busy: AtomicBool::new(false),
            dropped,
        }
    }
}

impl SourceState {
    pub(super) fn new(id: u32) -> Self {
        Self {
            id,
            parser: UnsafeCell::new(Parser::default()),
        }
    }
}

/// `MIDIReadProc`: `port` is a `PortState`, `conn` a `SourceState`.
pub(super) extern "C" fn read_proc(
    list: *const MIDIPacketList,
    port: *mut c_void,
    conn: *mut c_void,
) {
    // SAFETY: the port was created with a `PortState` refcon and each
    // source connected with a `SourceState` one; both outlive the port
    // (`mac/input.rs` frees them only after disposing it).
    let (port, src) = unsafe { (&*(port as *const PortState), &*(conn as *const SourceState)) };
    if port.busy.swap(true, Ordering::Acquire) {
        port.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: `busy` gives this call exclusive use of the sink and of
    // every source's parser (all parsers are only touched under it).
    let (sink, parser) = unsafe { (&mut *port.sink.get(), &mut *src.parser.get()) };
    let id = src.id;
    // SAFETY: CoreMIDI passes a valid packet list for the call's duration.
    unsafe {
        packets::for_each(list, |stamp, bytes| {
            let time = if stamp == 0 { host_now() } else { stamp };
            for &b in bytes {
                parser.feed(b, |kind| {
                    sink.push(Message {
                        source: id,
                        time,
                        kind,
                    })
                });
            }
        })
    };
    port.busy.store(false, Ordering::Release);
}
