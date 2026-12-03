//! Loopback through CoreMIDI: virtual sources → `Input` → `Receiver`.
//!
//! Needs a running MIDI server (any logged-in macOS session; also CI
//! runners). Virtual sources need nothing special: `MIDISourceCreate`
//! on any client, `MIDIReceived` to send. One test, so the phases run in
//! a fixed order in one process.

#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use bitdepth_midi::{host_now, sources, Input, Message, Receiver, VirtualSource};
use stave_core::{EventKind, NoteKind};

/// A note event's kind, channel and key; `None` for anything else.
fn note(m: &Message) -> Option<(NoteKind, i16, i16)> {
    match m.event {
        EventKind::Note(n) => Some((n.kind, n.channel, n.key)),
        _ => None,
    }
}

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
    let notes: Vec<_> = got.iter().filter_map(note).collect();
    assert_eq!(
        notes,
        [(NoteKind::On, 3, 60), (NoteKind::Off, 3, 60)],
        "{got:?}"
    );
    let EventKind::Note(on) = got[0].event else {
        unreachable!()
    };
    assert!(
        (on.velocity - 100.0 / 127.0).abs() < 1e-9,
        "MIDI 1.0's 7 bits read exactly through UMP: {}",
        on.velocity
    );
    assert!(got.iter().all(|m| m.time >= before && m.time <= host_now()));
    // A timestamp the sender gives arrives as given.
    early.send_at(&[0x90, 61, 1], before - 1).unwrap();
    let got = collect(&mut rx, early.id(), 1);
    assert_eq!(got.first().map(|m| m.time), Some(before - 1));

    // A second input sees an already-present source at open.
    drop(input);
    let (_input, mut rx) = Input::open().expect("reopen input");
    early.send(&[0x80, 62, 9]).unwrap();
    let got = collect(&mut rx, early.id(), 1);
    assert_eq!(got.first().and_then(note), Some((NoteKind::Off, 0, 62)));

    // Hot-plug still works for an input opened after the first was dropped.
    let late = VirtualSource::new("bitdepth-midi test B").expect("virtual source");
    await_connected(&mut rx, &late);
    late.send(&[0xE1, 0, 0x50]).unwrap();
    let got = collect(&mut rx, late.id(), 1);
    assert!(
        matches!(got.first().map(|m| m.event), Some(EventKind::Expression(_))),
        "{got:?}"
    );

    // MPE: forced on the late source, member-channel bends are the
    // note's own pitch.
    _input.set_mpe(late.id(), 15).unwrap();
    late.send(&[0x91, 64, 90]).unwrap();
    late.send(&[0xE1, 0, 0x60]).unwrap();
    let got = collect(&mut rx, late.id(), 2);
    let id = got.iter().find_map(|m| match m.event {
        EventKind::Note(n) if n.kind == NoteKind::On => Some(n.note_id),
        _ => None,
    });
    assert!(
        got.iter().any(|m| matches!(m.event,
            EventKind::NoteExpression(x) if Some(x.note.note_id) == id
                && x.kind == stave_core::NoteExpressionKind::Pitch)),
        "{got:?}"
    );
    let status = _input
        .statuses()
        .into_iter()
        .find(|s| s.id == late.id())
        .unwrap();
    assert_eq!(
        (status.lower_zone, status.forced, status.unsupported),
        (15, true, 0)
    );
    assert_eq!(rx.dropped(), 0);
}
