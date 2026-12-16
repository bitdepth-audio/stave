//! Loopback through the system's MIDI: virtual sources → `Input` → its
//! delivery callback. One test, so the phases run in a fixed order in
//! one process.
//!
//! macOS needs a running MIDI server (any logged-in session; also CI
//! runners). Linux needs the ALSA sequencer (`/dev/snd/seq`, the
//! `snd-seq` module): where it is absent the test passes vacuously,
//! unless `STAVE_REQUIRE_ALSA_SEQ` is set (CI sets it, so a missing
//! sequencer fails there). Windows cannot publish a source (see
//! `VirtualSource`).

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use stave_midi::{host_now, sources, Input, VirtualSource};

/// One delivery: `(source, time, message)`.
type Delivered = (u32, u64, [u8; 3]);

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

/// Deliveries until `want` have arrived or 2 s passed.
fn collect(delivered: &mpsc::Receiver<Delivered>, want: usize) -> Vec<Delivered> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got = Vec::new();
    while got.len() < want {
        let left = deadline.saturating_duration_since(Instant::now());
        match delivered.recv_timeout(left) {
            Ok(one) => got.push(one),
            Err(_) => break,
        }
    }
    got
}

#[test]
fn wanted_sources_deliver_their_bytes_and_others_are_not_connected() {
    if !midi_present() {
        return;
    }
    // Named for this process: other tests publish sources meanwhile.
    let name = |what: &str| format!("stave-midi test {what} {}", std::process::id());
    let (keys_name, late_name) = (name("keys"), name("late"));
    let keys = VirtualSource::new(&keys_name).expect("virtual source");
    let other = VirtualSource::new(&name("other")).expect("virtual source");
    assert!(sources()
        .iter()
        .any(|s| s.id == keys.id() && s.name.contains(&keys_name)));

    let (deliver, delivered) = mpsc::channel();
    let wakes = Arc::new(AtomicU32::new(0));
    let woken = wakes.clone();
    let input = Input::open(
        "stave-midi test",
        {
            let wanted = [keys_name, late_name.clone()];
            move |source| wanted.iter().any(|name| source.name.contains(name))
        },
        move |source, time, message| {
            let _ = deliver.send((source, time, message));
        },
        move || {
            woken.fetch_add(1, Ordering::Relaxed);
        },
    )
    .expect("open input");

    // Present at open: the wanted source is connected, the other is
    // not, though it sends first.
    let before = host_now();
    other.send(&[0x90, 1, 1]).unwrap();
    keys.send(&[0x93, 60, 100, 60, 0, 0xF8, 0xE3, 0, 0x40])
        .unwrap();
    let got = collect(&delivered, 3);
    let messages: Vec<[u8; 3]> = got.iter().map(|&(_, _, m)| m).collect();
    // Running status resolved, velocity 0 as sent, the clock byte gone.
    assert_eq!(messages, [[0x93, 60, 100], [0x93, 60, 0], [0xE3, 0, 0x40]]);
    assert!(got.iter().all(|&(source, _, _)| source == keys.id()));
    assert!(got
        .iter()
        .all(|&(_, time, _)| time >= before && time <= host_now()));
    assert!(wakes.load(Ordering::Relaxed) >= 1);

    // Plugged in later: connected by the hot-plug path, if wanted.
    let late_other = VirtualSource::new(&name("other, later")).expect("virtual source");
    let late = VirtualSource::new(&late_name).expect("virtual source");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got = Vec::new();
    while got.is_empty() {
        assert!(Instant::now() < deadline, "the late source never connected");
        late_other.send(&[0x90, 2, 2]).unwrap();
        late.send(&[0xB0, 1, 0]).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        got.extend(delivered.try_iter());
    }
    assert!(got
        .iter()
        .all(|&(source, _, m)| source == late.id() && m == [0xB0, 1, 0]));
    assert_eq!(input.lost().count(), 0);

    // Dropped: nothing more is delivered.
    let lost = input.lost();
    drop(input);
    got.extend(delivered.try_iter());
    keys.send(&[0x90, 3, 3]).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(delivered.try_iter().count(), 0);
    assert_eq!(lost.count(), 0);
}

/// An event input: the same sources, decoded. macOS reads them through
/// the MIDI 2.0 port (CoreMIDI upconverts the virtual source's MIDI
/// 1.0); Linux through the sequencer's MIDI 1.0 messages.
#[test]
fn an_event_input_decodes_notes_with_ids_and_a_forced_mpe_zone() {
    use stave_core::{EventKind, NoteExpressionKind, NoteKind};
    use stave_midi::SourceStatus;

    if !midi_present() {
        return;
    }
    let name = format!("stave-midi test events {}", std::process::id());
    let keys = VirtualSource::new(&name).expect("virtual source");
    let (deliver, delivered) = mpsc::channel();
    let wanted = name.clone();
    let input = Input::open_events(
        "stave-midi test events",
        move |source| source.name.contains(&wanted),
        move |source, time, event| {
            let _ = deliver.send((source, time, event));
        },
        || {},
    )
    .expect("open input");
    // Events until `done` says they are all there, or 2 s passed.
    type Decoded = (u32, u64, EventKind);
    let wait = |done: &dyn Fn(&[Decoded]) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while !done(&got) && Instant::now() < deadline {
            got.extend(delivered.recv_timeout(Duration::from_millis(10)));
        }
        got
    };

    let before = host_now();
    // Each message with its status: CoreMIDI's upconversion to UMP does
    // not resolve running status inside a packet (the second message
    // of `[0x93, 60, 100, 60, 0]` arrives as a system exclusive packet).
    keys.send(&[0x93, 60, 100, 0x93, 60, 0]).unwrap();
    let got = wait(&|got| got.len() >= 2);
    let notes: Vec<(NoteKind, i16, i16, i32)> = got
        .iter()
        .filter_map(|&(_, _, e)| match e {
            EventKind::Note(n) => Some((n.kind, n.channel, n.key, n.note_id)),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 2, "{got:?}");
    assert_eq!((notes[0].0, notes[0].1, notes[0].2), (NoteKind::On, 3, 60));
    assert_eq!((notes[1].0, notes[1].2), (NoteKind::Off, 60));
    assert_eq!(notes[0].3, notes[1].3, "the off names the on's note");
    let EventKind::Note(on) = got[0].2 else {
        unreachable!()
    };
    // Within half a 7-bit step: CoreMIDI upconverts to 16 bits by its
    // own rule (100 is 0xC924), the sequencer's 7 bits read exactly.
    assert!(
        (on.velocity - 100.0 / 127.0).abs() < 0.5 / 127.0,
        "velocity 100 read as {}",
        on.velocity
    );
    assert!(got
        .iter()
        .all(|&(source, time, _)| source == keys.id() && time >= before && time <= host_now()));

    // Forced MPE: a member channel's bend is its note's own pitch.
    input.set_mpe(keys.id(), 15);
    keys.send(&[0x91, 64, 90, 0xE1, 0, 0x60]).unwrap();
    // The zone's set-up comes first: the master's bend range as its RPN.
    let got = wait(&|got| {
        got.iter()
            .any(|(_, _, e)| matches!(e, EventKind::NoteExpression(_)))
    });
    let id = got.iter().find_map(|&(_, _, e)| match e {
        EventKind::Note(n) if n.kind == NoteKind::On => Some(n.note_id),
        _ => None,
    });
    assert!(
        got.iter().any(|&(_, _, e)| matches!(e,
            EventKind::NoteExpression(x) if Some(x.note.note_id) == id
                && x.kind == NoteExpressionKind::Pitch)),
        "{got:?}"
    );
    let status: Vec<SourceStatus> = input.statuses();
    let keys_status = status
        .iter()
        .find(|s| s.id == keys.id())
        .expect("connected");
    assert_eq!(
        (
            keys_status.lower_zone,
            keys_status.forced,
            keys_status.unsupported
        ),
        (15, true, 0)
    );
    assert_eq!(input.lost().count(), 0);
}
