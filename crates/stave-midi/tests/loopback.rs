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
