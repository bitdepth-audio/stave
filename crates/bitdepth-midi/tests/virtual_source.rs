//! Loopback through CoreMIDI: virtual sources → `Input` → `Receiver`.
//!
//! Needs a running MIDI server (any logged-in macOS session; also CI
//! runners). Virtual sources need nothing special: `MIDISourceCreate`
//! on any client, `MIDIReceived` to send. One test, so the phases run in
//! a fixed order in one process.

#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use bitdepth_midi::{host_now, sources, Input, Kind, Message, Receiver, VirtualSource};

/// Drains `rx` until `want` messages from `source` arrived or 1 s passed.
fn collect(rx: &mut Receiver, source: u32, want: usize) -> Vec<Message> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut got = Vec::new();
    while got.len() < want && Instant::now() < deadline {
        rx.drain(|m| {
            if m.source == source {
                got.push(m)
            }
        });
        std::thread::sleep(Duration::from_millis(2));
    }
    got
}

/// Sends until the input has connected `src` (a hot-plugged source
/// connects when the add notification lands), then returns.
fn await_connected(rx: &mut Receiver, src: &VirtualSource) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        src.send(&[0xB0, 1, 0]).unwrap();
        if !collect_quick(rx, src.id()).is_empty() {
            return;
        }
    }
    panic!("source {} never connected", src.id());
}

fn collect_quick(rx: &mut Receiver, source: u32) -> Vec<Message> {
    std::thread::sleep(Duration::from_millis(10));
    let mut got = Vec::new();
    rx.drain(|m| {
        if m.source == source {
            got.push(m)
        }
    });
    got
}

#[test]
fn notes_arrive_from_existing_and_hot_plugged_sources() {
    let (input, mut rx) = Input::open().expect("open input");
    let early = VirtualSource::new("bitdepth-midi test A").expect("virtual source");
    assert!(sources()
        .iter()
        .any(|s| s.id == early.id() && s.name.contains("test A")));

    // Created after `open`: connected by the hot-plug path.
    await_connected(&mut rx, &early);
    let before = host_now();
    early.send(&[0x93, 60, 100, 60, 0]).unwrap();
    let got = collect(&mut rx, early.id(), 2);
    let kinds: Vec<Kind> = got.iter().map(|m| m.kind).collect();
    assert_eq!(
        kinds,
        [
            Kind::NoteOn {
                ch: 3,
                key: 60,
                vel: 100
            },
            Kind::NoteOff {
                ch: 3,
                key: 60,
                vel: 0
            }
        ]
    );
    assert!(got.iter().all(|m| m.time >= before && m.time <= host_now()));

    // A second input sees an already-present source at open.
    drop(input);
    let (_input, mut rx) = Input::open().expect("reopen input");
    early.send(&[0x80, 62, 9]).unwrap();
    let got = collect(&mut rx, early.id(), 1);
    assert_eq!(
        got.first().map(|m| m.kind),
        Some(Kind::NoteOff {
            ch: 0,
            key: 62,
            vel: 9
        })
    );

    // Hot-plug still works for an input opened after the first was dropped.
    let late = VirtualSource::new("bitdepth-midi test B").expect("virtual source");
    await_connected(&mut rx, &late);
    late.send(&[0xE1, 0, 0x40]).unwrap();
    let got = collect(&mut rx, late.id(), 1);
    assert_eq!(
        got.first().map(|m| m.kind),
        Some(Kind::PitchBend { ch: 1, value: 0 })
    );
    assert_eq!(rx.dropped(), 0);
}
