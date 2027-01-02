//! `AudioEngine::reset`: after any history, the next blocks sound as a
//! fresh engine's first do: processors reset, PDC delay lines silent.

use crate::common::{render, Latent};
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Fault, Gain, GraphDesc, NodeId, ProcessContext, Processor,
};

/// A source that counts the frames it has made: its output depends on
/// everything it played before, until a reset.
struct Ramp {
    at: u32,
}

impl Processor for Ramp {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn reset(&mut self) {
        self.at = 0;
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            let v = (self.at + i as u32 + 1) as f32;
            for out in cx.outputs.iter_mut() {
                out[i] = v;
            }
        }
        self.at += cx.frames as u32;
    }
}

/// ramp → latent(L) → sum;  ramp → gain → sum: the short path runs
/// through a PDC delay line.
fn graph(latency: u32) -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 2, Ramp { at: 0 })
        .add(NodeId(2), 2, 2, Latent::new(2, latency))
        .add(NodeId(3), 2, 2, Gain::new(0.5))
        .add(NodeId(4), 2, 2, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .connect(NodeId(1), NodeId(3))
        .connect(NodeId(2), NodeId(4))
        .connect(NodeId(3), NodeId(4))
        .set_output(NodeId(4));
    g
}

#[test]
fn a_reset_engine_renders_as_fresh() {
    for exec in [ExecMode::Serial, ExecMode::Parallel { workers: 3 }] {
        let fresh = {
            let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
            assert_eq!(h.submit(graph(100)).unwrap().delays, 1);
            render(&mut a, 8, 64, 2)
        };
        let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
        h.submit(graph(100)).unwrap();
        let played = render(&mut a, 13, 64, 2);
        // The same stretch later on differs: the history changes the sound.
        assert!(played[0][320..] != fresh[0][..]);

        a.reset();
        let after = render(&mut a, 8, 64, 2);
        assert!(after == fresh, "{exec:?}: a reset plays as fresh");
    }
}

#[test]
fn reset_reaches_a_schedule_not_yet_adopted() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    h.submit(graph(10)).unwrap();
    render(&mut a, 5, 64, 2);
    // Sent, not yet picked up by a block: the reset adopts it first, so
    // the ramp handed across (kept, with its history) is the one reset.
    let mut kept = GraphDesc::new();
    kept.keep(NodeId(1), 0, 2)
        .add(NodeId(3), 2, 2, Gain::new(1.0))
        .connect(NodeId(1), NodeId(3))
        .set_output(NodeId(3));
    h.submit(kept).unwrap();
    a.reset();
    let out = render(&mut a, 1, 64, 2);
    assert_eq!(out[0][..3], [1.0, 2.0, 3.0]);
}

/// Passes silence; panics when reset.
struct Brittle;

impl Processor for Brittle {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn reset(&mut self) {
        panic!("brittle reset");
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

#[test]
fn a_panicking_reset_faults_its_node() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let mut g = graph(10);
    g.add(NodeId(9), 0, 2, Brittle)
        .connect(NodeId(9), NodeId(4));
    h.submit(g).unwrap();
    render(&mut a, 2, 64, 2);
    a.reset();
    assert_eq!(a.fault(), Some(Fault::Node(NodeId(9))));
    let out = render(&mut a, 2, 64, 2);
    assert!(
        out.iter().flatten().all(|&x| x == 0.0),
        "a fault plays silence"
    );
    // Another reset does not call the faulted processor again.
    a.reset();
}
