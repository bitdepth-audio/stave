//! Compiler: cycle rejection (old schedule keeps running), validation, structure.

mod common;

use bitdepth_engine::{
    compile, CompileEnv, CompileError, Engine, EngineConfig, Gain, GraphDesc, Layout, NodeId,
    SubmitError,
};
use common::{render, Counter, Noise};

fn env() -> CompileEnv {
    EngineConfig::new(48_000.0, 64).compile_env()
}

#[test]
fn cycle_is_an_error() {
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 1, 1, Gain::new(1.0))
        .add(NodeId(2), 1, 1, Gain::new(1.0))
        .add(NodeId(3), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(2), NodeId(3))
        .connect(NodeId(3), NodeId(2));
    let err = compile(g, &Layout::default(), &env())
        .err()
        .expect("cycle must fail");
    assert!(
        matches!(err, CompileError::Cycle(NodeId(2) | NodeId(3))),
        "{err:?}"
    );

    let mut g = GraphDesc::new();
    g.add(NodeId(1), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(1));
    assert_eq!(
        compile(g, &Layout::default(), &env()).err(),
        Some(CompileError::Cycle(NodeId(1)))
    );
}

#[test]
fn cycle_keeps_the_old_schedule_running() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Counter { count: 0 })
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    render(&mut a, 3, 64, 1);

    let mut bad = GraphDesc::new();
    bad.keep(NodeId(1), 0, 1)
        .add(NodeId(2), 1, 1, Gain::new(1.0))
        .add(NodeId(3), 1, 1, Gain::new(1.0))
        .connect(NodeId(2), NodeId(3))
        .connect(NodeId(3), NodeId(2))
        .set_output(NodeId(1));
    assert!(matches!(
        h.submit(bad),
        Err(SubmitError::Compile(CompileError::Cycle(_)))
    ));
    let out = render(&mut a, 1, 64, 1);
    assert_eq!(out[0][0], 4.0, "counter kept running in the old schedule");
    assert_eq!(a.generation(), 1);
}

#[test]
fn validation_errors() {
    let l = Layout::default();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 1, 1, Gain::new(1.0))
        .add(NodeId(1), 1, 1, Gain::new(1.0));
    assert_eq!(
        compile(g, &l, &env()).err(),
        Some(CompileError::DuplicateNode(NodeId(1)))
    );

    let mut g = GraphDesc::new();
    g.keep(NodeId(5), 1, 1);
    assert_eq!(
        compile(g, &l, &env()).err(),
        Some(CompileError::MissingProcessor(NodeId(5)))
    );

    let mut g = GraphDesc::new();
    g.add(NodeId(1), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(9));
    assert_eq!(
        compile(g, &l, &env()).err(),
        Some(CompileError::UnknownNode(NodeId(9)))
    );

    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Noise::new(1))
        .add(NodeId(2), 1, 1, Gain::new(1.0));
    g.connect(NodeId(1), NodeId(2))
        .connect(NodeId(1), NodeId(2));
    assert_eq!(
        compile(g, &l, &env()).err(),
        Some(CompileError::DuplicateEdge(NodeId(1), NodeId(2)))
    );
}

#[test]
fn chains_cluster_and_buffers_are_reused() {
    // Two 4-node tracks into a master: 3 clusters; the chains ping-pong.
    let mut g = GraphDesc::new();
    for t in 0..2u64 {
        let base = 10 * (t + 1);
        g.add(NodeId(base), 0, 2, Noise::new(t as u32));
        for k in 1..4 {
            g.add(NodeId(base + k), 2, 2, Gain::new(0.5))
                .connect(NodeId(base + k - 1), NodeId(base + k));
        }
        g.connect(NodeId(base + 3), NodeId(1));
    }
    g.add(NodeId(1), 2, 2, Gain::new(1.0)).set_output(NodeId(1));
    let c = compile(g, &Layout::default(), &env()).unwrap();
    assert_eq!(c.report.clusters, 3);
    assert_eq!(c.report.delays, 0);
    // 2 tracks x 4 nodes x 2 ch + mix 2 + master 2 = 22 without reuse.
    assert!(c.report.buffers < 22, "buffers {}", c.report.buffers);
}

#[test]
fn live_propagates_and_splits_clusters() {
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Noise::new(1))
        .add(NodeId(2), 1, 1, Gain::new(1.0))
        .add(NodeId(3), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(2), NodeId(3))
        .set_live(NodeId(2), true)
        .set_output(NodeId(3));
    let c = compile(g, &Layout::default(), &env()).unwrap();
    // [1] ahead, [2,3] live.
    assert_eq!(c.report.clusters, 2);
    assert_eq!(c.report.live_clusters, 1);
    assert!(!c.schedule.is_live(0) && c.schedule.is_live(1));
}
