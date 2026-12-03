//! `process` never allocates on the audio thread (assert_no_alloc), in
//! steady state, across a schedule swap, and with transport and events.

mod common;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, Event, EventKind, ExecMode, Gain, GraphDesc,
    NodeId, TransportCommand, WaitStrategy,
};
use common::{Latent, Noise, OnePole};

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

fn graph(first: bool) -> GraphDesc {
    let mut g = GraphDesc::new();
    for t in 0..8u64 {
        let id = NodeId(10 + t);
        if first {
            g.add(id, 0, 2, Noise::new(t as u32));
        } else {
            g.keep(id, 0, 2);
        }
        g.add(NodeId(100 + t), 2, 2, OnePole::new(0.3, 2))
            .connect(id, NodeId(100 + t))
            .connect(NodeId(100 + t), NodeId(1));
    }
    g.add(NodeId(50), 2, 2, Latent::new(2, 90))
        .connect(NodeId(10), NodeId(50))
        .connect(NodeId(50), NodeId(1));
    g.add(NodeId(1), 2, 2, Gain::new(0.5)).set_output(NodeId(1));
    g
}

fn blocks(a: &mut AudioEngine, n: usize, bufs: &mut [Vec<f32>; 2]) {
    let [l, r] = bufs;
    let mut outs: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
    for _ in 0..n {
        a.process(&[], &mut outs, 64);
    }
}

fn run(exec: ExecMode) {
    let (mut h, mut a): (EngineHandle, AudioEngine) =
        Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    let mut bufs = [vec![0.0f32; 64], vec![0.0f32; 64]];
    h.submit(graph(true)).unwrap();
    blocks(&mut a, 4, &mut bufs);

    assert_no_alloc(|| blocks(&mut a, 200, &mut bufs));

    // A swap (compiled outside the guard) adopted inside it.
    h.submit(graph(false)).unwrap();
    h.transport(TransportCommand::Play);
    h.transport(TransportCommand::Locate(4800));
    h.send_event(
        NodeId(1),
        Event::new(
            10,
            EventKind::Param {
                index: Gain::PARAM_GAIN,
                value: 0.25,
            },
        ),
    );
    assert_no_alloc(|| blocks(&mut a, 50, &mut bufs));
    assert_eq!(a.generation(), 2);
}

#[test]
fn no_alloc_serial_and_parallel() {
    run(ExecMode::Serial);
    run(ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::Spin,
    });
    run(ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::Park,
    });
    run(ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::HYBRID,
    });
}
