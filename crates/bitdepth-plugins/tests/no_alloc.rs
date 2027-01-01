//! `InsertProcessor::process` never allocates: parameter events, control
//! sets, notes, expression and a live automation lane included (Anvil, a stave
//! plugin, does not allocate in its own process).

// assert_no_alloc compiles its guard out of release builds.
#![cfg(debug_assertions)]

mod common;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::{Event, EventKind, Processor, Transport};
use common::{anvil, block, param, BLOCK, RATE};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn process_does_not_allocate() {
    let (mut p, mut c) = anvil();
    let output = param(&c, &["output · output"]);
    let gain = param(&c, &["gain · gain"]);
    let (mut w, r) = Lane::new(4);
    w.publish(&[Point::linear(0.0, 0.0), Point::linear(1.0, 1.0)])
        .unwrap();
    p.automate(output, r).unwrap();
    p.prepare(RATE, BLOCK);
    let events = [
        Event::new(
            3,
            EventKind::Param {
                index: gain,
                value: 0.3,
            },
        ),
        Event::new(
            4,
            EventKind::Cc {
                channel: 0,
                cc: 64,
                value: 1.0,
            },
        ),
        Event::new(
            5,
            EventKind::NoteOn {
                channel: 0,
                key: 60,
                velocity: 1.0,
                tuning: 0.5,
                id: 1,
            },
        ),
        Event::new(
            5,
            EventKind::NoteExpr {
                id: 1,
                channel: 0,
                key: 60,
                kind: bitdepth_engine::event::note_expr::PITCH,
                value: -2.0,
            },
        ),
        Event::new(
            6,
            EventKind::NoteExpr {
                id: 1,
                channel: 0,
                key: 60,
                kind: bitdepth_engine::event::note_expr::PRESSURE,
                value: 0.7,
            },
        ),
        Event::new(
            6,
            EventKind::PitchBend {
                channel: 0,
                value: 0.5,
            },
        ),
        Event::new(
            7,
            EventKind::Pressure {
                channel: 0,
                value: 0.3,
            },
        ),
        Event::new(
            8,
            EventKind::Cc {
                channel: 0,
                cc: 1,
                value: 0.6,
            },
        ),
        Event::new(
            90,
            EventKind::Param {
                index: gain,
                value: 0.7,
            },
        ),
        Event::new(100, EventKind::AllNotesOff),
    ];
    // A first block outside the guard: plugins may set up lazily.
    block(&mut p, 0, &events, Transport::default());
    let mut out = Vec::with_capacity(16);
    for i in 1..16 {
        let transport = Transport {
            playing: i > 4,
            position: (i * BLOCK) as u64,
            ..Transport::default()
        };
        assert!(c.set_value(gain, i as f64 / 16.0));
        assert_no_alloc(|| out.push(block_in_place(&mut p, &events, transport)));
    }
}

/// [`block`] without its allocations (the tone and output buffers).
fn block_in_place(
    p: &mut bitdepth_plugins::InsertProcessor,
    events: &[Event],
    transport: Transport,
) -> f32 {
    let x = [0.2f32; BLOCK];
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let inputs: [&[f32]; 2] = [&x, &x];
    let mut outputs: [&mut [f32]; 2] = [&mut l, &mut r];
    let mut cx = bitdepth_engine::ProcessContext {
        inputs: &inputs,
        outputs: &mut outputs,
        frames: BLOCK,
        events,
        transport,
        harmony: None,
        pool: &bitdepth_engine::InlinePool,
    };
    p.process(&mut cx);
    l[BLOCK - 1]
}
