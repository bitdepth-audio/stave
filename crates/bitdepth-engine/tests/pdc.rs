//! PDC null test: one signal through a latent and a non-latent path,
//! one inverted, cancels to exact silence once compensated.

mod common;

use bitdepth_engine::{Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, WaitStrategy};
use common::{render, Latent, Noise};

/// src → latent(L) → sum;  src → gain(-1) → sum.
fn null_graph(latency: u32, invert: f32) -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 2, Noise::new(7))
        .add(NodeId(2), 2, 2, Latent::new(2, latency))
        .add(NodeId(3), 2, 2, Gain::new(invert))
        .add(NodeId(4), 2, 2, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(1), NodeId(3))
        .connect(NodeId(2), NodeId(4))
        .connect(NodeId(3), NodeId(4))
        .set_output(NodeId(4));
    g
}

fn null_test(exec: ExecMode, latency: u32) {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    let r = h.submit(null_graph(latency, -1.0)).unwrap();
    assert_eq!(r.output_latency, latency);
    assert_eq!(r.delays, 1, "one delay on the short path");
    let out = render(&mut a, 40, 64, 2);
    for ch in &out {
        assert!(
            ch.iter().all(|&x| x == 0.0),
            "latency {latency}: not silent"
        );
    }
}

#[test]
fn null_within_a_block() {
    null_test(ExecMode::Serial, 37);
}

#[test]
fn null_across_blocks() {
    null_test(ExecMode::Serial, 300);
}

#[test]
fn null_parallel() {
    null_test(
        ExecMode::Parallel {
            workers: 3,
            wait: WaitStrategy::Spin,
        },
        129,
    );
}

#[test]
fn uncompensated_sum_is_not_silent() {
    // Same graph without inversion: proves the paths really carry signal.
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    h.submit(null_graph(37, 1.0)).unwrap();
    let out = render(&mut a, 4, 64, 2);
    assert!(out[0].iter().any(|&x| x != 0.0));
}
