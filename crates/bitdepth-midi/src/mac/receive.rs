//! The input port's receive callback: each packet's Universal MIDI
//! Packets through its source's `stave_core::mpe::Decoder` (which reads
//! them with `stave_core::ump`, the one parser), into the ring.
//!
//! Runs on CoreMIDI's high-priority receive thread, so it never
//! allocates, locks or blocks.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use stave_core::mpe::{Decoder, Zone};

use super::ffi::midi::{MIDIEventList, MIDIEventPacket};
use super::host_time::host_now;
use crate::channel::Sink;
use crate::message::Message;
use crate::source::SourceStatus;

/// The port's state: the ring's producing end.
pub(super) struct PortState {
    sink: UnsafeCell<Sink>,
    /// Held while a callback runs. CoreMIDI calls one port's block from
    /// one thread, but the ring is single-producer, so a re-entrant or
    /// concurrent call drops its packets (counted) instead of racing.
    busy: AtomicBool,
    dropped: Arc<AtomicU64>,
}

/// A source connection's refcon: its unique ID and its decoder.
pub(super) struct SourceState {
    id: u32,
    decoder: UnsafeCell<Decoder>,
    /// The MPE zone asked for: 0 follows the controller's own
    /// configuration message; 1..=15 forces a lower zone of that many
    /// member channels (for controllers that send none).
    wanted: AtomicU8,
    /// What the decoder was last set to (`wanted`'s values); receive
    /// thread only.
    applied: UnsafeCell<u8>,
    /// Lower and upper zone members as the decoder has them, for status.
    zones: AtomicU16,
    unsupported: AtomicU64,
}

// SAFETY: the cells are touched only by the receive callback under the
// port's `busy` flag; everything shared is atomic.
unsafe impl Sync for SourceState {}
// SAFETY: as above: the cell is the receive callback's alone.
unsafe impl Sync for PortState {}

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
    pub(super) fn new(id: u32, members: u8) -> Self {
        Self {
            id,
            decoder: UnsafeCell::new(Decoder::new()),
            wanted: AtomicU8::new(members.min(15)),
            applied: UnsafeCell::new(0),
            zones: AtomicU16::new(0),
            unsupported: AtomicU64::new(0),
        }
    }

    /// Force a lower MPE zone of `members` member channels (0: follow
    /// the controller); taken at its next packet.
    pub(super) fn set_mpe(&self, members: u8) {
        self.wanted.store(members.min(15), Ordering::Release);
    }

    pub(super) fn status(&self) -> SourceStatus {
        let zones = self.zones.load(Ordering::Relaxed);
        SourceStatus {
            id: self.id,
            lower_zone: zones as u8,
            upper_zone: (zones >> 8) as u8,
            forced: self.wanted.load(Ordering::Relaxed) > 0,
            unsupported: self.unsupported.load(Ordering::Relaxed),
        }
    }
}

/// The receive block's body (see `mac/block.rs`).
///
/// # Safety
/// `port` is the port's live `PortState`, `conn` the `SourceState` the
/// source was connected with (both outlive the port), and `list` a valid
/// event list for the call.
pub(super) unsafe fn receive(
    port: *const PortState,
    list: *const MIDIEventList,
    conn: *mut c_void,
) {
    // SAFETY: the caller's contract.
    let (port, src) = unsafe { (&*port, &*(conn as *const SourceState)) };
    if port.busy.swap(true, Ordering::Acquire) {
        port.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: `busy` gives this call exclusive use of the sink and of
    // every source's decoder (all are only touched under it).
    let (sink, decoder, applied) = unsafe {
        (
            &mut *port.sink.get(),
            &mut *src.decoder.get(),
            &mut *src.applied.get(),
        )
    };
    let id = src.id;
    let wanted = src.wanted.load(Ordering::Acquire);
    if wanted != *applied {
        let time = host_now();
        decoder.configure(0, Zone::Lower, wanted, &mut |e| {
            sink.push(Message {
                source: id,
                time,
                event: e.kind,
            })
        });
        *applied = wanted;
    }
    let mut unsupported = 0;
    // SAFETY: CoreMIDI passes a valid list for the call's duration.
    unsafe {
        for_each(list, |stamp, words| {
            let time = if stamp == 0 { host_now() } else { stamp };
            let mut push = |e: stave_core::Event| {
                sink.push(Message {
                    source: id,
                    time,
                    event: e.kind,
                })
            };
            let mut at = 0;
            while at < words.len() {
                if stave_core::ump::packet_words(words[at]) > words.len() - at {
                    // Truncated: the packet ends inside a message.
                    unsupported += 1;
                    break;
                }
                at += decoder.ump(0, &words[at..], &mut push).max(1);
            }
        })
    };
    unsupported += u64::from(decoder.take_unsupported());
    if unsupported > 0 {
        src.unsupported.fetch_add(unsupported, Ordering::Relaxed);
    }
    let zones =
        u16::from(decoder.members(Zone::Lower)) | u16::from(decoder.members(Zone::Upper)) << 8;
    src.zones.store(zones, Ordering::Relaxed);
    port.busy.store(false, Ordering::Release);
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
            p = words.add(count).cast::<MIDIEventPacket>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::channel;

    /// Build a `MIDIEventList` of `packets` in a word buffer, as CoreMIDI
    /// lays it out (`pack(4)`: protocol, count, then each packet's
    /// timestamp, word count and words end to end).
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

    #[test]
    fn packets_decode_into_events_with_their_timestamps_and_ids() {
        let (sink, mut rx) = channel();
        let port = PortState::new(sink);
        let src = SourceState::new(7, 0);
        // MIDI 2.0 note on (key 60, velocity 0xC000, pitch attribute
        // 60.5 in 7.9), per-note pitch bend, then the note off; a
        // truncated packet last.
        let on = [0x4090_3C03, 0xC000_7900];
        let bend = [0x4060_3C00, 0xA000_0000];
        let off = [0x4080_3C00, 0x0000_0000];
        let buf = list(&[
            (1000, &on),
            (2000, &bend),
            (3000, &off),
            (4000, &[0x4090_3C00]),
        ]);
        // SAFETY: a valid list for the call; port and source outlive it.
        unsafe {
            receive(
                &port,
                buf.as_ptr().cast(),
                &src as *const SourceState as *mut c_void,
            )
        };
        let mut got = Vec::new();
        rx.drain(|m| got.push(m));
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(
            got.iter().map(|m| (m.source, m.time)).collect::<Vec<_>>(),
            [(7, 1000), (7, 2000), (7, 3000)]
        );
        let stave_core::EventKind::Note(n) = got[0].event else {
            panic!("{:?}", got[0])
        };
        assert_eq!((n.key, n.tuning), (60, 0.5));
        assert!((n.velocity - 0xC000 as f64 / 65535.0).abs() < 1e-9);
        let stave_core::EventKind::NoteExpression(x) = got[1].event else {
            panic!("{:?}", got[1])
        };
        assert_eq!(x.note.note_id, n.note_id);
        assert_eq!(x.kind, stave_core::NoteExpressionKind::Pitch);
        assert_eq!(src.status().unsupported, 1, "the truncated packet");
    }

    #[test]
    fn a_forced_zone_turns_member_channel_bends_into_per_note_pitch() {
        let (sink, mut rx) = channel();
        let port = PortState::new(sink);
        let src = SourceState::new(9, 15);
        // MIDI 1.0 in UMP (type 2): note on channel 2, bend on channel 2.
        let buf = list(&[(5, &[0x2091_4064]), (6, &[0x20E1_0060])]);
        // SAFETY: as above.
        unsafe {
            receive(
                &port,
                buf.as_ptr().cast(),
                &src as *const SourceState as *mut c_void,
            )
        };
        let mut kinds = Vec::new();
        rx.drain(|m| kinds.push(m.event));
        assert!(kinds
            .iter()
            .any(|k| matches!(k, stave_core::EventKind::NoteExpression(_))));
        assert_eq!(src.status().lower_zone, 15);
        assert!(src.status().forced);
    }
}
