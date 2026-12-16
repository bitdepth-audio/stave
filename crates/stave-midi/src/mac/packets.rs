//! Walking a `MIDIPacketList` without materialising the packed structs.
//!
//! Layout (MIDIServices.h, `#pragma pack(4)`): the list is a `u32` count
//! followed by packets; a packet is a `u64` timestamp, a `u16` length and
//! that many data bytes. `MIDIPacketNext` rounds the next packet up to 4
//! bytes on arm64 and leaves it unaligned on x86_64.

use super::ffi::midi::MIDIPacketList;

const TIME: usize = 0;
const LEN: usize = 8;
const DATA: usize = 10;

/// Calls `f(timestamp, bytes)` for each packet in `list`.
///
/// # Safety
/// `list` must point to a valid `MIDIPacketList` that stays alive and
/// unmodified for the call.
pub(super) unsafe fn for_each(list: *const MIDIPacketList, mut f: impl FnMut(u64, &[u8])) {
    let base = list as *const u8;
    // SAFETY: a packet list starts with its u32 count (caller contract).
    let count = unsafe { (base as *const u32).read_unaligned() };
    // SAFETY: the first packet follows the count, inside the list.
    let mut p = unsafe { base.add(4) };
    for _ in 0..count {
        // SAFETY: `p` points at a packet header inside the list; the
        // fields are packed, hence unaligned reads.
        let (time, len) = unsafe {
            (
                (p.add(TIME) as *const u64).read_unaligned(),
                (p.add(LEN) as *const u16).read_unaligned(),
            )
        };
        // SAFETY: the packet holds `len` data bytes after its header.
        let data = unsafe { std::slice::from_raw_parts(p.add(DATA), len as usize) };
        f(time, data);
        // SAFETY: the next packet starts right after this one's data,
        // rounded as `MIDIPacketNext` does.
        p = unsafe { next(p.add(DATA + len as usize)) };
    }
}

#[cfg(target_arch = "aarch64")]
fn next(end: *const u8) -> *const u8 {
    end.wrapping_add(end.align_offset(4))
}

#[cfg(not(target_arch = "aarch64"))]
fn next(end: *const u8) -> *const u8 {
    end
}

#[cfg(test)]
mod tests {
    use super::super::ffi::midi::{MIDIPacketListAdd, MIDIPacketListInit};
    use super::*;

    #[test]
    fn reads_lists_built_by_coremidi() {
        let mut buf = [0u32; 256];
        let list = buf.as_mut_ptr() as *mut MIDIPacketList;
        let size = std::mem::size_of_val(&buf);
        // SAFETY: `buf` is `size` writable, 4-aligned bytes.
        let mut pkt = unsafe { MIDIPacketListInit(list) };
        // Odd lengths exercise the arm64 rounding; distinct timestamps
        // keep CoreMIDI from merging packets.
        for (t, bytes) in [
            (5u64, &[0x90u8, 60, 100][..]),
            (9, &[0xF8]),
            (12, &[0x80, 60, 0, 0xC0, 3]),
        ] {
            // SAFETY: `pkt` is the current packet of `list`, `size` bytes long.
            pkt = unsafe { MIDIPacketListAdd(list, size, pkt, t, bytes.len(), bytes.as_ptr()) };
            assert!(!pkt.is_null());
        }
        let mut got = Vec::new();
        // SAFETY: `list` was built above and is alive.
        unsafe { for_each(list, |t, d| got.push((t, d.to_vec()))) };
        assert_eq!(
            got,
            [
                (5, vec![0x90, 60, 100]),
                (9, vec![0xF8]),
                (12, vec![0x80, 60, 0, 0xC0, 3])
            ]
        );
    }
}
