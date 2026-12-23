//! What a tempo change costs the main thread: `set_transport` with a new
//! tempo on a 20-track session running on the offline clock, as a tempo
//! drag sends it once per frame. The rebuild itself never touches the
//! audio thread's allocator: the engine adopts the new schedule without
//! allocating (bitdepth-engine's no_alloc tests) and the old one goes to
//! its collector.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::session::{Clip, Note};

/// Ten MIDI tracks of eight 4-bar clips (64 notes each) and ten audio tracks.
fn session() -> Shared {
    crate::device::use_no_audio();
    let mut s = Studio::empty(crate::projects::scratch("tempo-cost"));
    for i in 0..20 {
        let kind = if i % 2 == 0 { Kind::Midi } else { Kind::Audio };
        let id = s.add(kind);
        if kind == Kind::Midi {
            let t = s.session.tracks.iter_mut().find(|t| t.id == id).unwrap();
            for c in 0..8u32 {
                let notes = (0..64)
                    .map(|n| Note {
                        beat: f64::from(n) * 0.25,
                        len: 0.25,
                        key: 48 + (n % 24) as u8,
                        velocity: 0.8,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>()
                    .into();
                t.clips.push(Clip {
                    id: id * 100 + c,
                    name: String::new(),
                    file: String::new(),
                    start: f64::from(c) * 16.0,
                    offset: 0.0,
                    length: 16.0,
                    gain_db: 0.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    notes,
                    expression: Vec::new(),
                    transpose: 0,
                    detune: 0,
                });
            }
        }
    }
    let rig = Rig::open(&s.prefs.device).expect("the offline clock opens");
    s.attach(rig);
    Arc::new(Mutex::new(s))
}

#[test]
fn a_tempo_drag_frame_rebuilds_well_inside_a_window_frame() {
    let st = session();
    let frames = 200;
    let mut worst = Duration::ZERO;
    let started = Instant::now();
    for i in 0..frames {
        let at = Instant::now();
        set_transport(&st, |t| t.tempo = 120.0 + f64::from(i) * 0.1).unwrap();
        worst = worst.max(at.elapsed());
    }
    let mean = started.elapsed() / frames;
    eprintln!("set_transport with a tempo change, 20 tracks: mean {mean:?}, worst {worst:?} over {frames} frames");
    assert!(
        lock(&st).notices.current().is_none(),
        "{:?}",
        lock(&st).notices.current()
    );
    // Measured on an M-series Mac: mean ~0.2 ms, worst ~2 ms (release and
    // dev alike). The bound is a quarter of a 60 Hz frame, so a shared CI
    // machine passes and a regression to a per-frame stall does not.
    assert!(mean < Duration::from_millis(4), "mean {mean:?}");
}
