//! The MIDI 2.0 port's receive callback (an event input): each packet's
//! Universal MIDI Packets through the source's state (its
//! `stave_core::mpe::Decoder`) to the caller.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks.

use std::ffi::c_void;

use super::conn::Conn;
use super::ffi::midi::{MIDIEventList, MIDIEventPacket};
use super::host_time::host_now;

/// The receive block's body (see `block.rs`).
///
/// # Safety
/// `conn` is the `Conn` the source was connected with (which, with the
/// port it names, outlives the CoreMIDI port) and `list` a valid event
/// list for the call.
pub(super) unsafe fn receive(list: *const MIDIEventList, conn: *mut c_void) {
    // SAFETY: the caller's contract.
    let conn = unsafe { &*(conn as *const Conn) };
    conn.deliver(|deliver, src| {
        let mut delivered = false;
        // SAFETY: CoreMIDI passes a valid list for the call's duration.
        unsafe {
            for_each(list, |stamp, words| {
                let time = if stamp == 0 { host_now() } else { stamp };
                delivered |= src.ump(deliver, time, words);
            })
        };
        delivered
    })
}

/// Calls `f(timestamp, words)` for each packet of `list`.
///
/// # Safety
/// `list` must be a valid `MIDIEventList` for the call.
unsafe fn for_each(list: *const MIDIEventList, mut f: impl FnMut(u64, &[u32])) {
    // SAFETY: the caller's contract; packets are read unaligned (the
    // structs are `pack(4)`) and each word count is bounded by 64.
    unsafe {
        let n = std::ptr::addr_of!((*list).numPackets).read_unaligned();
        let mut p = std::ptr::addr_of!((*list).packet).cast::<MIDIEventPacket>();
        for _ in 0..n {
            let stamp = std::ptr::addr_of!((*p).timeStamp).read_unaligned();
            let count = (std::ptr::addr_of!((*p).wordCount).read_unaligned() as usize).min(64);
            let words = std::ptr::addr_of!((*p).words).cast::<u32>();
            let mut buf = [0u32; 64];
            for (i, w) in buf.iter_mut().enumerate().take(count) {
                *w = words.add(i).read_unaligned();
            }
            f(stamp, &buf[..count]);
            // `MIDIEventPacketNext`: the next packet follows the last
            // used word.
            p = words.add(count).cast::<MIDIEventPacket>();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc};

    use stave_core::EventKind;

    use super::*;
    use crate::port::{Deliver, Port};
    use crate::source_state::SourceState;

    /// A `MIDIEventList` of `packets` in a word buffer, as CoreMIDI lays
    /// it out (`pack(4)`: protocol, count, then each packet's timestamp,
    /// word count and words end to end).
    fn list(packets: &[(u64, &[u32])]) -> Vec<u32> {
        let mut v = vec![2, packets.len() as u32];
        for (stamp, words) in packets {
            v.extend([*stamp as u32, (*stamp >> 32) as u32, words.len() as u32]);
            v.extend_from_slice(words);
        }
        // Room for a full packet past the end, as a real list has.
        v.extend([0; 70]);
        v
    }

    type Got = mpsc::Receiver<(u32, u64, EventKind)>;

    /// An event port and a connection of source `id` to it.
    fn connected(id: u32, members: u8) -> (Box<Port<Deliver>>, Conn, Got) {
        let (tx, rx) = mpsc::channel();
        let deliver = Deliver::Events(Box::new(move |s, t, e| {
            let _ = tx.send((s, t, e));
        }));
        let port = Box::new(Port::new(deliver, Arc::default(), || {}));
        let conn = Conn {
            deliver: &*port,
            state: Arc::new(SourceState::new(id, members)),
        };
        (port, conn, rx)
    }

    fn call(conn: &Conn, buf: &[u32]) {
        // SAFETY: a valid list for the call; the connection and its port
        // outlive it.
        unsafe { receive(buf.as_ptr().cast(), (conn as *const Conn).cast_mut().cast()) };
    }

    #[test]
    fn packets_decode_into_events_with_their_timestamps_and_ids() {
        let (_port, conn, rx) = connected(7, 0);
        // MIDI 2.0 note on (key 60, velocity 0xC000, pitch attribute
        // 60.5 in 7.9), per-note pitch bend, then the note off; a
        // truncated packet last.
        let on = [0x4090_3C03, 0xC000_7900];
        let bend = [0x4060_3C00, 0xA000_0000];
        let off = [0x4080_3C00, 0x0000_0000];
        call(
            &conn,
            &list(&[
                (1000, &on),
                (2000, &bend),
                (3000, &off),
                (4000, &[0x4090_3C00]),
            ]),
        );
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(
            got.iter().map(|g| (g.0, g.1)).collect::<Vec<_>>(),
            [(7, 1000), (7, 2000), (7, 3000)]
        );
        let EventKind::Note(n) = got[0].2 else {
            panic!("{:?}", got[0])
        };
        assert_eq!((n.key, n.tuning), (60, 0.5));
        let EventKind::NoteExpression(x) = got[1].2 else {
            panic!("{:?}", got[1])
        };
        assert_eq!(x.note.note_id, n.note_id);
        assert_eq!(conn.state.status().unsupported, 1, "the truncated packet");
    }

    #[test]
    fn an_unstamped_packet_takes_the_time_it_was_read() {
        let (_port, conn, rx) = connected(1, 0);
        let before = host_now();
        call(&conn, &list(&[(0, &[0x2090_3C40])]));
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(got.len(), 1);
        assert!((before..=host_now()).contains(&got[0].1));
    }

    #[test]
    fn a_forced_zone_turns_member_channel_bends_into_per_note_pitch() {
        let (_port, conn, rx) = connected(9, 15);
        // MIDI 1.0 in UMP (type 2): note on channel 2, bend on channel 2.
        call(&conn, &list(&[(5, &[0x2091_4064]), (6, &[0x20E1_0060])]));
        assert!(rx
            .try_iter()
            .any(|g| matches!(g.2, EventKind::NoteExpression(_))));
        assert_eq!(conn.state.status().lower_zone, 15);
        assert!(conn.state.status().forced);
    }
}
