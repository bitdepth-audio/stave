//! The MIDI 2.0 port's receive callback as an Objective-C block, written
//! by hand (no block crate): `MIDIInputPortCreateWithProtocol` takes a
//! `MIDIReceiveBlock` and calls it on CoreMIDI's receive thread.
//!
//! The block is laid out as the Blocks ABI's literal (`isa`, flags,
//! `invoke`, descriptor) and captures nothing: everything a call needs
//! comes in its source's refcon (`Conn`). So it is one immutable
//! `static`, marked global (`BLOCK_IS_GLOBAL`, `isa` =
//! `_NSConcreteGlobalBlock`): the runtime's `Block_copy` returns it as it
//! is and `Block_release` leaves it alone, no copy or dispose helpers,
//! and it lives as long as the process, however long CoreMIDI keeps it.

use std::ffi::{c_int, c_ulong, c_void};

use super::ffi::midi::MIDIEventList;
use super::receive::receive;

/// The Blocks ABI's `BLOCK_IS_GLOBAL`.
const BLOCK_IS_GLOBAL: c_int = 1 << 28;

#[repr(C)]
struct Descriptor {
    reserved: c_ulong,
    size: c_ulong,
}

/// Opaque: only its address is used.
#[repr(C)]
struct BlockClass {
    _opaque: [u8; 0],
}

// libSystem (libsystem_blocks) exports the global block class.
extern "C" {
    static _NSConcreteGlobalBlock: BlockClass;
}

/// A `MIDIReceiveBlock`: `void (^)(const MIDIEventList *, void *srcConnRefCon)`.
#[repr(C)]
struct ReceiveBlock {
    isa: *const BlockClass,
    flags: c_int,
    reserved: c_int,
    invoke: unsafe extern "C" fn(*const ReceiveBlock, *const MIDIEventList, *mut c_void),
    descriptor: *const Descriptor,
}

// SAFETY: immutable after initialisation; its pointers are to statics.
unsafe impl Sync for ReceiveBlock {}

static DESCRIPTOR: Descriptor = Descriptor {
    reserved: 0,
    size: std::mem::size_of::<ReceiveBlock>() as c_ulong,
};

static RECEIVE: ReceiveBlock = ReceiveBlock {
    isa: &raw const _NSConcreteGlobalBlock,
    flags: BLOCK_IS_GLOBAL,
    reserved: 0,
    invoke,
    descriptor: &DESCRIPTOR,
};

/// The block, as `MIDIInputPortCreateWithProtocol` takes it.
pub(super) fn receive_block() -> *const c_void {
    (&raw const RECEIVE).cast()
}

/// The block's body.
unsafe extern "C" fn invoke(
    _block: *const ReceiveBlock,
    list: *const MIDIEventList,
    conn: *mut c_void,
) {
    // SAFETY: CoreMIDI calls the block with a valid list and the refcon
    // the source was connected with: a `Conn` that outlives the port.
    unsafe { receive(list, conn) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_is_a_global_block_literal() {
        // The Blocks ABI's literal on a 64-bit target: isa, flags and
        // reserved (two ints), invoke, descriptor.
        assert_eq!(std::mem::size_of::<ReceiveBlock>(), 32);
        assert_eq!(std::mem::offset_of!(ReceiveBlock, flags), 8);
        assert_eq!(std::mem::offset_of!(ReceiveBlock, invoke), 16);
        assert_eq!(std::mem::offset_of!(ReceiveBlock, descriptor), 24);
        assert!(!RECEIVE.isa.is_null());
        assert_eq!(RECEIVE.flags & BLOCK_IS_GLOBAL, BLOCK_IS_GLOBAL);
        assert_eq!(DESCRIPTOR.size, 32);
    }
}
