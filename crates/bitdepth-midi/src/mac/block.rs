//! The input port's receive callback as an Objective-C block, written
//! by hand (no block crate): `MIDIInputPortCreateWithProtocol` takes a
//! `MIDIReceiveBlock` and calls it on CoreMIDI's receive thread.
//!
//! The block is laid out as the Blocks ABI's literal (`isa`, flags,
//! `invoke`, descriptor) with the port's state appended as its one
//! capture. It is marked global (`BLOCK_IS_GLOBAL`, `isa` =
//! `_NSConcreteGlobalBlock`), so the runtime's `Block_copy` returns it
//! as it is and `Block_release` leaves it alone: no copy or dispose
//! helpers, and its memory is ours. It lives in a `Box` that outlives
//! the port (freed only after `MIDIPortDispose`).

use std::ffi::{c_int, c_ulong, c_void};

use super::ffi::midi::MIDIEventList;
use super::receive::{receive, PortState};

/// The Blocks ABI's `BLOCK_IS_GLOBAL`.
const BLOCK_IS_GLOBAL: c_int = 1 << 28;

#[repr(C)]
struct Descriptor {
    reserved: c_ulong,
    size: c_ulong,
}

static DESCRIPTOR: Descriptor = Descriptor {
    reserved: 0,
    size: std::mem::size_of::<ReceiveBlock>() as c_ulong,
};

// libSystem (libsystem_blocks) exports the global block class.
extern "C" {
    static _NSConcreteGlobalBlock: c_void;
}

/// A `MIDIReceiveBlock` carrying the port's state.
#[repr(C)]
pub(super) struct ReceiveBlock {
    isa: *const c_void,
    flags: c_int,
    reserved: c_int,
    invoke: unsafe extern "C" fn(*const ReceiveBlock, *const MIDIEventList, *mut c_void),
    descriptor: *const Descriptor,
    port: *const PortState,
}

impl ReceiveBlock {
    /// A block delivering to `port`, which must outlive every call.
    pub(super) fn new(port: *const PortState) -> Box<Self> {
        Box::new(Self {
            isa: std::ptr::addr_of!(_NSConcreteGlobalBlock),
            flags: BLOCK_IS_GLOBAL,
            reserved: 0,
            invoke,
            descriptor: &DESCRIPTOR,
            port,
        })
    }

    /// The block as `MIDIInputPortCreateWithProtocol` takes it.
    pub(super) fn as_ptr(&self) -> *const c_void {
        (self as *const Self).cast()
    }
}

/// The block's body: `(const MIDIEventList *, void *srcConnRefCon)`.
unsafe extern "C" fn invoke(
    block: *const ReceiveBlock,
    list: *const MIDIEventList,
    conn: *mut c_void,
) {
    // SAFETY: CoreMIDI calls the block it was given, whose `port`
    // outlives the port (see the module docs), with a valid list and the
    // refcon the source was connected with.
    unsafe { receive((*block).port, list, conn) }
}
