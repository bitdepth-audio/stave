//! Parked nodes and per-node arrival latency.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bitdepth_engine::{Engine, EngineConfig, Gain, GraphDesc, NodeId};
use common::{render, Latent, Noise, Probe};

#[test]
fn a_parked_node_keeps_its_processor_but_never_runs() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Noise::new(3))
        .add(
            NodeId(2),
            1,
            1,
            Probe {
                calls: calls.clone(),
            },
        )
        .connect(NodeId(1), NodeId(2))
        .park(NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    let out = render(&mut a, 4, 64, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 0, "parked: never called");
    assert!(
        out[0].iter().all(|&x| x == 0.0),
        "a parked node's outputs read as silence"
    );
    // Unparked, the same instance runs again.
    let mut g = GraphDesc::new();
    g.keep(NodeId(1), 0, 1)
        .keep(NodeId(2), 1, 1)
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    render(&mut a, 2, 64, 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "the kept processor runs once unparked"
    );
}

#[test]
fn arrival_is_the_latency_of_the_slowest_path_into_a_node() {
    let (mut h, _a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 2, Noise::new(1))
        .add(NodeId(2), 2, 2, Latent::new(2, 100))
        .add(NodeId(3), 2, 2, Gain::new(1.0))
        .add(NodeId(4), 2, 2, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(1), NodeId(3))
        .connect(NodeId(2), NodeId(4))
        .connect(NodeId(3), NodeId(4))
        .set_output(NodeId(4));
    h.submit(g).unwrap();
    let l = h.layout();
    assert_eq!(
        (
            l.arrival(NodeId(1)),
            l.arrival(NodeId(2)),
            l.arrival(NodeId(3)),
            l.arrival(NodeId(4))
        ),
        (Some(0), Some(100), Some(0), Some(100))
    );
}
