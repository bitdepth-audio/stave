//! The CoreMIDI read callback: parse each packet and deliver its
//! messages.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks: delivery is through a [`Port`] it never
//! waits for, and the caller's wake follows the port's release.

use std::cell::UnsafeCell;
use std::ffi::c_void;

use super::ffi::midi::MIDIPacketList;
use super::host_time::host_now;
use super::packets;
use crate::parser::Parser;
use crate::port::{Deliver, Port};

/// A source connection's refcon: its unique ID and running-status state.
pub(super) struct SourceState {
    id: u32,
    /// Only touched by the read proc inside the port's `with`.
    parser: UnsafeCell<Parser>,
}

impl SourceState {
    pub(super) fn new(id: u32) -> Self {
        Self {
            id,
            parser: UnsafeCell::new(Parser::default()),
        }
    }
}

/// `MIDIReadProc`: `port` is a `Port<Deliver>`, `conn` a `SourceState`.
///
/// CoreMIDI calls one port's read proc from one thread, so the port is
/// never waited for: a re-entrant or concurrent call loses its packets
/// (counted) instead of delivering beside the call in progress.
pub(super) extern "C" fn read_proc(
    list: *const MIDIPacketList,
    port: *mut c_void,
    conn: *mut c_void,
) {
    // SAFETY: the port was created with a `Port<Deliver>` refcon and each
    // source connected with a `SourceState` one; both outlive the port
    // (`mac/input.rs` frees them only after disposing it).
    let (port, src) = unsafe {
        (
            &*(port as *const Port<Deliver>),
            &*(conn as *const SourceState),
        )
    };
    port.with(0, |deliver| {
        // SAFETY: every source's parser is only touched here, inside
        // the port's `with`, which one call at a time is in.
        let parser = unsafe { &mut *src.parser.get() };
        let id = src.id;
        let mut delivered = false;
        // SAFETY: CoreMIDI passes a valid packet list for the call's duration.
        unsafe {
            packets::for_each(list, |stamp, bytes| {
                let time = if stamp == 0 { host_now() } else { stamp };
                for &b in bytes {
                    parser.feed(b, |message| {
                        deliver(id, time, message);
                        delivered = true;
                    });
                }
            })
        };
        delivered
    });
}

#[cfg(test)]
mod tests {
    use super::super::ffi::midi::{MIDIPacketListAdd, MIDIPacketListInit};
    use super::*;
    use crate::port::collect;

    /// Calls the read proc as CoreMIDI does, with a list of `packets`
    /// (timestamp, bytes) it built.
    fn receive(port: &Port<Deliver>, src: &SourceState, packets: &[(u64, &[u8])]) {
        let mut buf = [0u32; 256];
        let list = buf.as_mut_ptr() as *mut MIDIPacketList;
        let size = std::mem::size_of_val(&buf);
        // SAFETY: `buf` is `size` writable, 4-aligned bytes.
        let mut pkt = unsafe { MIDIPacketListInit(list) };
        for (time, bytes) in packets {
            // SAFETY: `pkt` is the current packet of `list`, `size` bytes long.
            pkt = unsafe { MIDIPacketListAdd(list, size, pkt, *time, bytes.len(), bytes.as_ptr()) };
            assert!(!pkt.is_null());
        }
        read_proc(
            list,
            (port as *const Port<Deliver>).cast_mut().cast(),
            (src as *const SourceState).cast_mut().cast(),
        );
    }

    #[test]
    fn packets_become_messages_of_their_source_at_their_stamps() {
        let (port, collected) = collect::port();
        let src = SourceState::new(5);
        let before = host_now();
        receive(
            &port,
            &src,
            &[
                (100, &[0x90, 60, 100]),
                // Running status carries from one packet to the next.
                (200, &[61, 64]),
                // Unstamped: the time the read proc ran.
                (0, &[0x80, 60, 0]),
            ],
        );
        // And from one list to the next.
        receive(&port, &src, &[(300, &[62, 9])]);
        let got = collected.take();
        assert!(got.iter().all(|&(source, _, _)| source == 5));
        let messages: Vec<[u8; 3]> = got.iter().map(|&(_, _, m)| m).collect();
        assert_eq!(
            messages,
            [
                [0x90, 60, 100],
                [0x90, 61, 64],
                [0x80, 60, 0],
                [0x80, 62, 9]
            ]
        );
        assert_eq!((got[0].1, got[1].1, got[3].1), (100, 200, 300));
        assert!((before..=host_now()).contains(&got[2].1));
        assert_eq!(collected.lost(), 0);
    }

    #[test]
    fn a_re_entered_read_proc_loses_its_list_and_counts_it() {
        let (port, collected) = collect::port();
        let src = SourceState::new(5);
        port.with(0, |_| {
            receive(
                &port,
                &src,
                &[(100, &[0x90, 60, 100]), (200, &[0x80, 60, 0])],
            );
            false
        });
        assert_eq!((collected.take(), collected.lost()), (vec![], 1));
    }
}
