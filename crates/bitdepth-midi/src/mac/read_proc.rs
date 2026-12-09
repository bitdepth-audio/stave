//! The CoreMIDI read callback: parse each packet and push to the ring.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks: the ring is behind a [`Port`] it never
//! waits for, and the consumer's wake follows the ring's release.

use std::cell::UnsafeCell;
use std::ffi::c_void;

use super::ffi::midi::MIDIPacketList;
use super::host_time::host_now;
use super::packets;
use crate::channel::Sink;
use crate::message::Message;
use crate::parser::Parser;
use crate::port::Port;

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

/// `MIDIReadProc`: `port` is a `Port<Sink>`, `conn` a `SourceState`.
///
/// CoreMIDI calls one port's read proc from one thread, so the port is
/// never waited for: a re-entrant or concurrent call loses its packets
/// (counted) instead of racing for the single-producer ring.
pub(super) extern "C" fn read_proc(
    list: *const MIDIPacketList,
    port: *mut c_void,
    conn: *mut c_void,
) {
    // SAFETY: the port was created with a `Port<Sink>` refcon and each
    // source connected with a `SourceState` one; both outlive the port
    // (`mac/input.rs` frees them only after disposing it).
    let (port, src) = unsafe {
        (
            &*(port as *const Port<Sink>),
            &*(conn as *const SourceState),
        )
    };
    port.with(0, |sink| {
        // SAFETY: every source's parser is only touched here, inside
        // the port's `with`, which one call at a time is in.
        let parser = unsafe { &mut *src.parser.get() };
        let id = src.id;
        let mut pushed = false;
        // SAFETY: CoreMIDI passes a valid packet list for the call's duration.
        unsafe {
            packets::for_each(list, |stamp, bytes| {
                let time = if stamp == 0 { host_now() } else { stamp };
                for &b in bytes {
                    parser.feed(b, |kind| {
                        pushed |= sink.push(Message {
                            source: id,
                            time,
                            kind,
                        })
                    });
                }
            })
        };
        pushed
    });
}

#[cfg(test)]
mod tests {
    use super::super::ffi::midi::{MIDIPacketListAdd, MIDIPacketListInit};
    use super::*;
    use crate::channel::channel;
    use crate::message::Kind;

    /// Calls the read proc as CoreMIDI does, with a list of `packets`
    /// (timestamp, bytes) it built.
    fn receive(port: &Port<Sink>, src: &SourceState, packets: &[(u64, &[u8])]) {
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
            (port as *const Port<Sink>).cast_mut().cast(),
            (src as *const SourceState).cast_mut().cast(),
        );
    }

    #[test]
    fn packets_become_messages_of_their_source_at_their_stamps() {
        let (port, mut rx) = channel();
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
        let mut got = Vec::new();
        rx.drain(|m| got.push(m));
        assert!(got.iter().all(|m| m.source == 5));
        let kinds: Vec<Kind> = got.iter().map(|m| m.kind).collect();
        let on = |key, vel| Kind::NoteOn { ch: 0, key, vel };
        let off = |key, vel| Kind::NoteOff { ch: 0, key, vel };
        assert_eq!(kinds, [on(60, 100), on(61, 64), off(60, 0), off(62, 9)]);
        assert_eq!((got[0].time, got[1].time, got[3].time), (100, 200, 300));
        assert!((before..=host_now()).contains(&got[2].time));
        assert_eq!(rx.dropped(), 0);
    }

    #[test]
    fn a_re_entered_read_proc_loses_its_list_and_counts_it() {
        let (port, mut rx) = channel();
        let src = SourceState::new(5);
        port.with(0, |_| {
            receive(
                &port,
                &src,
                &[(100, &[0x90, 60, 100]), (200, &[0x80, 60, 0])],
            );
            false
        });
        let mut got = 0;
        rx.drain(|_| got += 1);
        assert_eq!((got, rx.dropped()), (0, 1));
    }
}
