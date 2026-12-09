//! The WinMM input callback: decode the packed message, stamp it and
//! push it to the ring.
//!
//! Runs on a thread of the driver's, one per device, so it never
//! allocates, locks or blocks.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use windows_sys::Win32::Media::Audio::HMIDIIN;
use windows_sys::Win32::Media::MM_MIM_DATA;

use crate::channel::Sink;
use crate::message::{Kind, Message};
use crate::parser::Parser;

/// Tries a callback makes for the ring before it drops its message:
/// tens of milliseconds, about a scheduler quantum. The holder is
/// another device's callback inside a ring push (well under a
/// microsecond), so a callback waits at all only if that thread was
/// descheduled mid-push, and gives up only if it stayed so.
const SPINS: u32 = 1 << 20;

/// The ring's producing end, shared by every device's callback.
pub(super) struct PortState {
    sink: UnsafeCell<Sink>,
    /// Held while a callback pushes. The ring is single-producer and
    /// devices call back on separate threads, so they take turns: a
    /// callback spins for the other's push to end rather than lose a
    /// note off, and drops its message (counted) if that never comes.
    busy: AtomicBool,
    dropped: Arc<AtomicU64>,
}

// SAFETY: `sink` is only touched while `busy` is held.
unsafe impl Sync for PortState {}
// SAFETY: as above; nothing in it is tied to a thread.
unsafe impl Send for PortState {}

impl PortState {
    pub(super) fn new(sink: Sink) -> Self {
        let dropped = sink.dropped_counter();
        Self {
            sink: UnsafeCell::new(sink),
            busy: AtomicBool::new(false),
            dropped,
        }
    }

    fn push(&self, m: Message) {
        for _ in 0..SPINS {
            if !self.busy.swap(true, Ordering::Acquire) {
                // SAFETY: `busy` gives this call exclusive use of the sink.
                unsafe { (*self.sink.get()).push(m) };
                self.busy.store(false, Ordering::Release);
                return;
            }
            std::hint::spin_loop();
        }
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// One open device's callback instance.
pub(super) struct DeviceState {
    id: u32,
    stamps: Stamps,
    port: Arc<PortState>,
}

impl DeviceState {
    pub(super) fn new(id: u32, port: Arc<PortState>) -> Self {
        Self {
            id,
            stamps: Stamps::default(),
            port,
        }
    }

    /// Call right before `midiInStart`, which zeroes the driver's clock.
    pub(super) fn started(&self, host_now: u64) {
        self.stamps.start.store(host_now, Ordering::Relaxed);
        self.stamps.last_ms.store(0, Ordering::Relaxed);
    }
}

/// WinMM's timestamps (milliseconds since `midiInStart`, in 32 bits) on
/// the host clock. Atomics only so the opening thread can set the start;
/// one device's callbacks never overlap.
#[derive(Default)]
struct Stamps {
    /// Host time of `midiInStart`.
    start: AtomicU64,
    /// The latest timestamp, with the wraps of the 32-bit counter (one
    /// every 49.7 days) carried into the high half.
    last_ms: AtomicU64,
}

impl Stamps {
    /// The host time of a message stamped `ms`.
    fn at(&self, ms: u32) -> u64 {
        const WRAP: u64 = 1 << 32;
        let last = self.last_ms.load(Ordering::Relaxed);
        let mut full = (last & !(WRAP - 1)) | ms as u64;
        // Far behind the latest stamp: the counter wrapped. Slightly
        // behind (a driver delivering out of order) is left as it is.
        if full + WRAP / 2 < last {
            full += WRAP;
        }
        self.last_ms.store(full.max(last), Ordering::Relaxed);
        self.start.load(Ordering::Relaxed) + full * 1_000_000
    }
}

/// The message in a `MIM_DATA` word: status in the low byte, then the
/// data bytes. WinMM has already resolved running status, so each word
/// is one whole message; realtime bytes decode to `None`, like every
/// status the parser skips.
fn short_message(packed: u32) -> Option<Kind> {
    let [status, d1, d2, _] = packed.to_le_bytes();
    let mut parser = Parser::default();
    let mut kind = None;
    for byte in [status, d1, d2] {
        // The first message is the word's; a one-byte message's unused
        // data byte must not start a second under running status.
        if kind.is_none() {
            parser.feed(byte, |k| kind = Some(k));
        }
    }
    kind
}

/// `MidiInProc`: `instance` is a `DeviceState`. SysEx (`MIM_LONGDATA`)
/// never arrives: the message model has none, so no buffer is queued for
/// it and WinMM discards it.
///
/// # Safety
/// `instance` must point to a `DeviceState` that lives for the call.
pub(super) unsafe extern "system" fn midi_in_proc(
    _handle: HMIDIIN,
    msg: u32,
    instance: usize,
    packed: usize,
    ms: usize,
) {
    if msg != MM_MIM_DATA {
        return;
    }
    // SAFETY: the device was opened with a `DeviceState` instance that
    // outlives the handle (`hub.rs` frees it only after closing).
    let device = unsafe { &*(instance as *const DeviceState) };
    if let Some(kind) = short_message(packed as u32) {
        device.port.push(Message {
            source: device.id,
            time: device.stamps.at(ms as u32),
            kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::channel;

    /// A `MIM_DATA` word as the driver packs it.
    fn word(status: u8, d1: u8, d2: u8) -> u32 {
        u32::from_le_bytes([status, d1, d2, 0])
    }

    #[test]
    fn decodes_each_channel_message() {
        assert_eq!(word(0x93, 60, 100), 0x0064_3C93);
        let cases = [
            (
                (0x93, 60, 100),
                Kind::NoteOn {
                    ch: 3,
                    key: 60,
                    vel: 100,
                },
            ),
            (
                (0x93, 60, 0),
                Kind::NoteOff {
                    ch: 3,
                    key: 60,
                    vel: 0,
                },
            ),
            (
                (0x80, 62, 9),
                Kind::NoteOff {
                    ch: 0,
                    key: 62,
                    vel: 9,
                },
            ),
            (
                (0xB1, 7, 127),
                Kind::Cc {
                    ch: 1,
                    cc: 7,
                    value: 127,
                },
            ),
            ((0xE5, 0, 0x40), Kind::PitchBend { ch: 5, value: 0 }),
            ((0xE5, 0x7F, 0x7F), Kind::PitchBend { ch: 5, value: 8191 }),
            (
                (0xA2, 60, 50),
                Kind::Other {
                    status: 0xA2,
                    data: [60, 50],
                },
            ),
        ];
        for ((status, d1, d2), want) in cases {
            assert_eq!(short_message(word(status, d1, d2)), Some(want));
        }
    }

    #[test]
    fn a_short_message_ignores_the_bytes_past_its_length() {
        // One data byte: whatever the driver left in the third is not a
        // second program change under running status.
        for junk in [0, 9, 0x7F] {
            assert_eq!(
                short_message(word(0xC4, 7, junk)),
                Some(Kind::Other {
                    status: 0xC4,
                    data: [7, 0]
                })
            );
        }
        // No data bytes.
        assert_eq!(
            short_message(word(0xF6, 5, 6)),
            Some(Kind::Other {
                status: 0xF6,
                data: [0, 0]
            })
        );
        // The high byte of the word is not the message's.
        assert_eq!(
            short_message(0xFF00_0000 | word(0x90, 60, 1)),
            Some(Kind::NoteOn {
                ch: 0,
                key: 60,
                vel: 1
            })
        );
    }

    #[test]
    fn realtime_and_malformed_words_decode_to_nothing() {
        for status in [0xF8, 0xFA, 0xFE, 0xFF, 0xF4, 0xF5, 0xF0, 0xF7] {
            assert_eq!(short_message(word(status, 0, 0)), None, "{status:#x}");
        }
        // A word that starts with a data byte has no status.
        assert_eq!(short_message(word(60, 100, 0)), None);
    }

    #[test]
    fn stamps_are_milliseconds_after_the_start() {
        let s = Stamps::default();
        s.start.store(5_000, Ordering::Relaxed);
        assert_eq!(s.at(0), 5_000);
        assert_eq!(s.at(1), 1_005_000);
        assert_eq!(s.at(2_500), 2_500_005_000);
    }

    #[test]
    fn stamps_carry_the_32_bit_wrap() {
        let s = Stamps::default();
        assert_eq!(s.at(u32::MAX - 1), (u32::MAX as u64 - 1) * 1_000_000);
        // 3 ms later the counter has wrapped to 1.
        assert_eq!(s.at(1), ((1u64 << 32) + 1) * 1_000_000);
        assert_eq!(s.at(40), ((1u64 << 32) + 40) * 1_000_000);
        // And again, 49.7 days on.
        assert_eq!(s.at(u32::MAX), ((1u64 << 32) + u32::MAX as u64) * 1_000_000);
        assert_eq!(s.at(0), (2u64 << 32) * 1_000_000);
    }

    #[test]
    fn a_stamp_slightly_out_of_order_is_not_a_wrap() {
        let s = Stamps::default();
        assert_eq!(s.at(1_000), 1_000_000_000);
        assert_eq!(s.at(998), 998_000_000);
        assert_eq!(s.at(1_001), 1_001_000_000);
    }

    #[test]
    fn the_callback_pushes_stamped_messages_from_its_device() {
        let (sink, mut rx) = channel();
        let port = Arc::new(PortState::new(sink));
        let device = DeviceState::new(77, port.clone());
        device.started(9_000);
        let instance = &device as *const DeviceState as usize;
        let call = |msg, packed: u32, ms: usize| {
            // SAFETY: `instance` is a live `DeviceState`.
            unsafe { midi_in_proc(std::ptr::null_mut(), msg, instance, packed as usize, ms) }
        };
        call(MM_MIM_DATA, word(0x90, 60, 100), 12);
        call(MM_MIM_DATA, word(0xF8, 0, 0), 13); // clock: nothing
        call(MM_MIM_DATA + 1, word(0x90, 61, 100), 14); // MIM_LONGDATA: not ours
        call(MM_MIM_DATA, word(0x80, 60, 0), 15);
        let mut got = Vec::new();
        rx.drain(|m| got.push(m));
        assert_eq!(
            got,
            [
                Message {
                    source: 77,
                    time: 12_009_000,
                    kind: Kind::NoteOn {
                        ch: 0,
                        key: 60,
                        vel: 100
                    }
                },
                Message {
                    source: 77,
                    time: 15_009_000,
                    kind: Kind::NoteOff {
                        ch: 0,
                        key: 60,
                        vel: 0
                    }
                },
            ]
        );
        assert_eq!(rx.dropped(), 0);
    }

    #[test]
    fn devices_calling_back_at_once_lose_nothing() {
        const EACH: u32 = 1_000;
        let (sink, mut rx) = channel();
        let port = Arc::new(PortState::new(sink));
        let threads: Vec<_> = (0..4u32)
            .map(|id| {
                let device = DeviceState::new(id, port.clone());
                std::thread::spawn(move || {
                    let instance = &device as *const DeviceState as usize;
                    for n in 0..EACH {
                        let packed = word(0xB0, (n & 0x7F) as u8, (n >> 7) as u8) as usize;
                        // SAFETY: `instance` is a live `DeviceState`.
                        unsafe {
                            midi_in_proc(std::ptr::null_mut(), MM_MIM_DATA, instance, packed, 0)
                        };
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        // Each device's messages arrive complete and in its own order.
        let mut next = [0u32; 4];
        rx.drain(|m| {
            let Kind::Cc { cc, value, .. } = m.kind else {
                panic!("{m:?}")
            };
            assert_eq!(cc as u32 | (value as u32) << 7, next[m.source as usize]);
            next[m.source as usize] += 1;
        });
        assert_eq!(next, [EACH; 4]);
        assert_eq!(rx.dropped(), 0);
    }
}
