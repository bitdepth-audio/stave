//! A processor that panics does not hang the device callback: the block
//! returns, and the engine plays silence and says it is faulted.

use std::sync::mpsc;
use std::time::Duration;

use crate::common::Noise;
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext, Processor,
};

/// Passes its input until block `at`, then panics.
struct Panics {
    blocks: u32,
    at: u32,
}

impl Processor for Panics {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, _: &mut ProcessContext) {
        self.blocks += 1;
        assert!(self.blocks <= self.at, "the test's processor panics");
    }
}

/// Eight noise sources, each through its own panicking node, into the output.
fn graph() -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(NodeId(0), 2, 2, Gain::new(1.0)).set_output(NodeId(0));
    for k in 0..8u64 {
        let (source, node) = (NodeId(100 + k), NodeId(200 + k));
        g.add(source, 0, 2, Noise::new(k as u32 + 1));
        g.add(node, 2, 2, Panics { blocks: 0, at: 3 });
        g.connect(source, node);
        g.connect(source, NodeId(0));
    }
    g
}

#[test]
fn a_panicking_processor_silences_the_engine_and_never_hangs_it() {
    for exec in [
        ExecMode::Serial,
        ExecMode::Parallel { workers: 2 },
        ExecMode::Parallel { workers: 4 },
    ] {
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
            h.submit(graph()).unwrap();
            let mut bufs = [vec![0.0f32; 64], vec![0.0f32; 64]];
            let mut heard = Vec::new();
            for _ in 0..8 {
                let [l, r] = &mut bufs;
                let mut outs: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
                a.process(&[], &mut outs, 64);
                heard.push(outs.iter().any(|o| o.iter().any(|&x| x != 0.0)));
            }
            let _ = done.send((heard, a.faulted()));
        });
        let (heard, faulted) = finished
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{exec:?}: the callback never returned"));
        assert!(faulted, "{exec:?}: the engine does not say it faulted");
        assert_eq!(
            heard,
            [true, true, true, false, false, false, false, false],
            "{exec:?}: sound before the panic, silence from it on"
        );
    }
}

/// With no graph, as after a fault, the engine plays silence into the
/// part of each output it was given, as it does with one: a channel
/// shorter than the block is not a panic.
#[test]
fn silence_fits_an_output_shorter_than_the_block() {
    let (_h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let (mut short, mut whole) = (vec![1.0f32; 32], vec![1.0f32; 64]);
    let mut outs: [&mut [f32]; 2] = [&mut short[..], &mut whole[..]];
    a.process(&[], &mut outs, 64);
    assert_eq!(whole, [0.0; 64]);
}
