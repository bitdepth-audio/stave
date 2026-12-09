//! Recompiles keep processor and delay-line state by NodeId.

use crate::common::{self, render, Latent, Noise};
use bitdepth_engine::{Engine, EngineConfig, Gain, GraphDesc, NodeId};

#[test]
fn processor_state_survives_recompile() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, common::Counter { count: 0 })
        .add(NodeId(9), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(9))
        .set_output(NodeId(9));
    h.submit(g).unwrap();
    let out = render(&mut a, 10, 64, 1);
    assert_eq!(*out[0].last().unwrap(), 10.0);

    // Insert a new x2 gain between the kept counter and the kept output.
    let mut g = GraphDesc::new();
    g.keep(NodeId(1), 0, 1)
        .add(NodeId(5), 1, 1, Gain::new(2.0))
        .keep(NodeId(9), 1, 1)
        .connect(NodeId(1), NodeId(5))
        .connect(NodeId(5), NodeId(9))
        .set_output(NodeId(9));
    h.submit(g).unwrap();
    let out = render(&mut a, 1, 64, 1);
    assert_eq!(out[0][0], 22.0, "counter continued at 11, doubled");
    assert_eq!(a.generation(), 2);
}

/// src → latent(100) → sum; src → sum (gets a 100-sample PDC delay).
fn latent_graph(keep: bool) -> GraphDesc {
    let mut g = GraphDesc::new();
    if keep {
        g.keep(NodeId(1), 0, 1)
            .keep(NodeId(2), 1, 1)
            .keep(NodeId(3), 1, 1);
    } else {
        g.add(NodeId(1), 0, 1, Noise::new(3))
            .add(NodeId(2), 1, 1, Latent::new(1, 100))
            .add(NodeId(3), 1, 1, Gain::new(0.5));
    }
    g.connect(NodeId(1), NodeId(2))
        .connect(NodeId(1), NodeId(3))
        .connect(NodeId(2), NodeId(3))
        .set_output(NodeId(3));
    g
}

#[test]
fn delay_lines_survive_recompile() {
    let cfg = EngineConfig::new(48_000.0, 64);
    let (mut h_ref, mut a_ref) = Engine::new(cfg.clone());
    h_ref.submit(latent_graph(false)).unwrap();
    let reference = render(&mut a_ref, 20, 64, 1);

    let (mut h, mut a) = Engine::new(cfg);
    h.submit(latent_graph(false)).unwrap();
    let mut out = render(&mut a, 7, 64, 1);
    // Mid-stream recompile of the identical graph, everything kept.
    let report = h.submit(latent_graph(true)).unwrap();
    assert_eq!(report.delays, 1);
    out[0].extend(render(&mut a, 13, 64, 1).remove(0));
    assert_eq!(out[0], reference[0], "output continuous across the swap");
}
