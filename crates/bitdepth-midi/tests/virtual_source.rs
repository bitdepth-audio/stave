//! Loopback through the system's MIDI: virtual sources → `Input` →
//! `Receiver`. One test, so the phases run in a fixed order in one
//! process.
//!
//! macOS needs a running MIDI server (any logged-in session; also CI
//! runners). Linux needs the ALSA sequencer (`/dev/snd/seq`, the
//! `snd-seq` module): where it is absent the test passes vacuously,
//! unless `STAVE_REQUIRE_ALSA_SEQ` is set (CI sets it, so a missing
//! sequencer fails there). Windows cannot publish a source (see
//! `VirtualSource`).

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::time::{Duration, Instant};

use bitdepth_midi::{host_now, sources, Input, Message, Receiver, VirtualSource};
use stave_core::{EventKind, NoteExpressionKind, NoteKind};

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

/// Whether the system's MIDI is there to loop through.
fn midi_present() -> bool {
    if cfg!(target_os = "macos") || std::path::Path::new("/dev/snd/seq").exists() {
        return true;
    }
    assert!(
        std::env::var_os("STAVE_REQUIRE_ALSA_SEQ").is_none(),
        "STAVE_REQUIRE_ALSA_SEQ is set but /dev/snd/seq is not there"
    );
    eprintln!("no /dev/snd/seq: the MIDI loopback test passes vacuously");
    false
}

#[test]
fn notes_arrive_from_existing_and_hot_plugged_sources() {
    if !midi_present() {
        return;
    }
    let (input, mut rx) = Input::open().expect("open input");
    let early = VirtualSource::new("bitdepth-midi test A").expect("virtual source");
    assert!(sources()
        .iter()
        .any(|s| s.id == early.id() && s.name.contains("test A")));

    // Created after `open`: connected by the hot-plug path.
    await_connected(&mut rx, &early);
    let before = host_now();
    // Each message with its status: CoreMIDI's upconversion to UMP does
    // not resolve running status inside a packet.
    early.send(&[0x93, 60, 100, 0x93, 60, 0]).unwrap();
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
        (on.velocity - 100.0 / 127.0).abs() < 0.5 / 127.0,
        "velocity 100 read as {}",
        on.velocity
    );
    assert!(got.iter().all(|m| m.time >= before && m.time <= host_now()));
    // A timestamp the sender gives arrives as given (CoreMIDI carries
    // it; the ALSA sequencer stamps on arrival).
    #[cfg(target_os = "macos")]
    {
        early.send_at(&[0x90, 61, 1], before - 1).unwrap();
        let got = collect(&mut rx, early.id(), 1);
        assert_eq!(got.first().map(|m| m.time), Some(before - 1));
    }

    // A second input sees an already-present source at open.
    drop(input);
    let (input, mut rx) = Input::open().expect("reopen input");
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
    // note's own pitch. (The zone's set-up, the master's bend range as
    // its RPN, comes first.)
    input.set_mpe(late.id(), 15);
    late.send(&[0x91, 64, 90, 0xE1, 0, 0x60]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut got = Vec::new();
    while !got
        .iter()
        .any(|m: &Message| matches!(m.event, EventKind::NoteExpression(_)))
        && Instant::now() < deadline
    {
        got.extend(collect_quick(&mut rx, late.id()));
    }
    let id = got.iter().find_map(|m| match m.event {
        EventKind::Note(n) if n.kind == NoteKind::On => Some(n.note_id),
        _ => None,
    });
    assert!(
        got.iter().any(|m| matches!(m.event,
            EventKind::NoteExpression(x) if Some(x.note.note_id) == id
                && x.kind == NoteExpressionKind::Pitch)),
        "{got:?}"
    );
    let status = input
        .statuses()
        .into_iter()
        .find(|s| s.id == late.id())
        .expect("the late source is connected");
    assert_eq!(
        (status.lower_zone, status.forced, status.unsupported),
        (15, true, 0)
    );
    assert_eq!(rx.dropped(), 0);
}
