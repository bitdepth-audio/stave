//! Engine expression through the insert bridge to a real instrument:
//! Apple's DLSMusicDevice (on every Mac) holds a released note while the
//! engine's CC64 says the pedal is down, and an all-notes-off (transport
//! stop) lifts the pedal so the held note stops.

#![cfg(target_os = "macos")]

use bitdepth_engine::{Event, EventKind, InlinePool, ProcessContext, Processor, Transport};
use bitdepth_plugins::{
    Format, Insert, InsertControl, InsertProcessor, Kind, PluginId, PluginInfo,
};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;

fn dls() -> Option<(InsertProcessor, InsertControl)> {
    let Some(c) = stave_host::au::components()
        .into_iter()
        .find(|c| c.name == "DLSMusicDevice")
    else {
        eprintln!("DLSMusicDevice not registered: skipped");
        return None;
    };
    let info = PluginInfo {
        id: PluginId::AudioUnit(c.codes),
        name: c.name,
        vendor: c.manufacturer,
        format: Format::AudioUnit,
        kind: Kind::Instrument,
    };
    let (mut p, c) = Insert::open(&info, RATE, BLOCK).expect("DLS opens");
    p.prepare(RATE, BLOCK);
    Some((p, c))
}

/// Run `blocks` blocks, `events(b)` delivered in block `b`; the left channel.
fn run(p: &mut InsertProcessor, blocks: usize, events: impl Fn(usize) -> Vec<Event>) -> Vec<f32> {
    let mut left = vec![0.0f32; blocks * BLOCK];
    let mut right = vec![0.0f32; BLOCK];
    for b in 0..blocks {
        let ev = events(b);
        let mut outputs: [&mut [f32]; 2] = [&mut left[b * BLOCK..(b + 1) * BLOCK], &mut right];
        let mut cx = ProcessContext {
            inputs: &[],
            outputs: &mut outputs,
            frames: BLOCK,
            events: &ev,
            transport: Transport::default(),
            pool: &InlinePool,
        };
        p.process(&mut cx);
    }
    left
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64
}

const ON: EventKind = EventKind::NoteOn {
    channel: 0,
    key: 60,
    velocity: 0.9,
};
const OFF: EventKind = EventKind::NoteOff {
    channel: 0,
    key: 60,
    velocity: 0.0,
};
const PEDAL: EventKind = EventKind::Cc {
    channel: 0,
    cc: 64,
    value: 1.0,
};

#[test]
fn cc64_holds_the_note_and_all_notes_off_lets_it_go() {
    let (Some((mut plain, c1)), Some((mut pedal, c2)), Some((mut stopped, c3))) =
        (dls(), dls(), dls())
    else {
        return;
    };
    // Note on at block 0, off at block 40 (≈ 0.2 s); listen from block 120 (0.64 s) on.
    let (off_at, stop_at, from) = (40, 80, 120);
    let script = |pedal: bool, stop: bool| {
        move |b: usize| match b {
            0 if pedal => vec![Event::new(0, PEDAL), Event::new(5, ON)],
            0 => vec![Event::new(5, ON)],
            b if b == off_at => vec![Event::new(0, OFF)],
            b if b == stop_at && stop => vec![Event::new(0, EventKind::AllNotesOff)],
            _ => vec![],
        }
    };
    let a = run(&mut plain, 240, script(false, false));
    let b = run(&mut pedal, 240, script(true, false));
    let c = run(&mut stopped, 240, script(true, true));
    let tail = |x: &[f32]| energy(&x[from * BLOCK..]);
    eprintln!(
        "after note-off: plain {:.3e}, pedal {:.3e}, pedal then stop {:.3e}",
        tail(&a),
        tail(&b),
        tail(&c)
    );
    assert!(energy(&a[..off_at * BLOCK]) > 1e-6, "the note sounds");
    assert!(
        tail(&b) > 10.0 * tail(&a),
        "the pedal holds the note past its note-off"
    );
    assert!(
        tail(&c) * 10.0 < tail(&b),
        "all-notes-off lifts the pedal: the held note stops"
    );
    // Processors first: the controls tear the plugins down.
    drop((plain, pedal, stopped));
    drop((c1, c2, c3));
}
