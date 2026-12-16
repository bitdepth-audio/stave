//! The CoreMIDI read callback of a MIDI 1.0 port (a message input):
//! each packet's bytes through the source's state (its parser, which
//! carries running status from one packet to the next) to the caller.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks: delivery is through a [`Port`] it never
//! waits for, and the caller's wake follows the port's release.
//!
//! [`Port`]: crate::port::Port

use std::ffi::c_void;

use super::conn::Conn;
use super::ffi::midi::MIDIPacketList;
use super::host_time::host_now;
use super::packets;

/// `MIDIReadProc`: `conn` is the source's [`Conn`] (the port's refcon,
/// the same port, is not needed).
pub(super) extern "C" fn read_proc(
    list: *const MIDIPacketList,
    _port: *mut c_void,
    conn: *mut c_void,
) {
    // SAFETY: each source is connected with a `Conn` refcon, which with
    // the port it names outlives the CoreMIDI port (`mac/hub.rs`,
    // `mac/input.rs` free them only after disposing it).
    let conn = unsafe { &*(conn as *const Conn) };
    conn.deliver(|deliver, src| {
        let mut delivered = false;
        // SAFETY: CoreMIDI passes a valid packet list for the call's duration.
        unsafe {
            packets::for_each(list, |stamp, bytes| {
                let time = if stamp == 0 { host_now() } else { stamp };
                delivered |= src.bytes(deliver, time, bytes);
            })
        };
        delivered
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::ffi::midi::{MIDIPacketListAdd, MIDIPacketListInit};
    use super::*;
    use crate::port::{collect, Deliver, Port};
    use crate::source_state::SourceState;

    /// Calls the read proc as CoreMIDI does, with a list of `packets`
    /// (timestamp, bytes) it built.
    fn receive(conn: &Conn, packets: &[(u64, &[u8])]) {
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
            conn.deliver.cast_mut().cast(),
            (conn as *const Conn).cast_mut().cast(),
        );
    }

    fn conn(port: &Port<Deliver>, id: u32) -> Conn {
        Conn {
            deliver: port,
            state: Arc::new(SourceState::new(id, 0)),
        }
    }

    #[test]
    fn packets_become_messages_of_their_source_at_their_stamps() {
        let (port, collected) = collect::port();
        let src = conn(&port, 5);
        let before = host_now();
        receive(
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
        receive(&src, &[(300, &[62, 9])]);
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
        let src = conn(&port, 5);
        port.with(0, |_| {
            receive(&src, &[(100, &[0x90, 60, 100]), (200, &[0x80, 60, 0])]);
            false
        });
        assert_eq!((collected.take(), collected.lost()), (vec![], 1));
    }
}
