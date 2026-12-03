//! A looping run never allocates on the audio thread (assert_no_alloc):
//! wraps inside and across callbacks, events carried over a wrap, loop
//! changes, automation, serial and parallel.

mod common;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::{
    AudioEngine, ClipPlayer, Engine, EngineConfig, Event, EventKind, ExecMode, Gain, GraphDesc,
    NodeId, TransportCommand, WaitStrategy,
};
use common::ramp;

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

fn callbacks(a: &mut AudioEngine, n: usize, buf: &mut [f32]) {
    for i in 0..n {
        let frames = [64, 200, 9][i % 3];
        a.process(&[], &mut [&mut buf[..frames]], frames);
    }
}

fn run(exec: ExecMode) {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    let (mut w, r) = Lane::new(4);
    w.publish(&[Point::linear(0.0, 0.0), Point::curved(0.1, 1.0, 0.7)])
        .unwrap();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, ClipPlayer::new(ramp(10_000), 0))
        .add(NodeId(2), 1, 1, Gain::with_automation(1.0, r, |v| v))
        .add(NodeId(3), 1, 1, Gain::new(0.5))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(2), NodeId(3))
        .set_output(NodeId(3));
    h.submit(g).unwrap();
    let mut buf = vec![0.0f32; 200];
    callbacks(&mut a, 4, &mut buf);
    while !a.threads_ready() {
        std::thread::yield_now();
    }

    h.transport(TransportCommand::Loop(Some((1_000, 1_050))));
    h.transport(TransportCommand::Locate(990));
    h.transport(TransportCommand::Play);
    h.send_event(
        NodeId(3),
        Event::new(
            40,
            EventKind::Param {
                index: Gain::PARAM_GAIN,
                value: 0.25,
            },
        ),
    );
    assert_no_alloc(|| callbacks(&mut a, 300, &mut buf));

    h.transport(TransportCommand::Loop(Some((0, 3_001))));
    h.send_event(
        NodeId(3),
        Event::new(
            63,
            EventKind::Param {
                index: Gain::PARAM_GAIN,
                value: 0.75,
            },
        ),
    );
    assert_no_alloc(|| callbacks(&mut a, 300, &mut buf));

    h.transport(TransportCommand::Loop(None));
    assert_no_alloc(|| callbacks(&mut a, 30, &mut buf));
    assert!(h.position() > 3_001);
}

#[test]
fn looping_never_allocates() {
    run(ExecMode::Serial);
    run(ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::Spin,
    });
    run(ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::Park,
    });
}
