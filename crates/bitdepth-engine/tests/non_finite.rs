//! A NaN or an infinity never leaves the node that made it, and never
//! enters from the device: the engine plays zeros for that block, counts
//! it, and the node keeps running.

use crate::common::OnePole;
use bitdepth_engine::{
    Engine, EngineConfig, EngineHandle, ExecMode, Gain, GraphDesc, NodeId, ProcessContext,
    Processor,
};

const BLOCKS: u32 = 8;
/// The block that goes wrong.
const BAD: u32 = 3;
/// Where in it (the last sample of a block shorter than this).
const AT: usize = 17;

/// What a [`Glitch`] puts out in block [`BAD`].
#[derive(Clone, Copy)]
enum Fault {
    /// Sound as usual on both channels, but for one sample of the first.
    Sample(f32),
    /// Zeros: what the engine should make of the block above.
    Zeros,
}

/// Two channels of a steady 0.25, but for block [`BAD`].
struct Glitch {
    block: u32,
    fault: Fault,
}

impl Processor for Glitch {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let fault = (self.block == BAD).then_some(self.fault);
        self.block += 1;
        for out in cx.outputs.iter_mut() {
            let level = if matches!(fault, Some(Fault::Zeros)) {
                0.0
            } else {
                0.25
            };
            out[..cx.frames].fill(level);
        }
        if let Some(Fault::Sample(bad)) = fault {
            cx.outputs[0][AT.min(cx.frames - 1)] = bad;
        }
    }
}

const SOURCE: NodeId = NodeId(1);
const POLE: NodeId = NodeId(2);
const OUT: NodeId = NodeId(0);

/// The source into a one-pole (recursive) and, beside it, into the output.
fn render_from_a_node(exec: ExecMode, frames: usize, fault: Fault) -> (Vec<f32>, EngineHandle) {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    let mut g = GraphDesc::new();
    g.add(SOURCE, 0, 2, Glitch { block: 0, fault })
        .add(POLE, 2, 2, OnePole::new(0.2, 2))
        .add(OUT, 2, 2, Gain::new(1.0))
        .connect(SOURCE, POLE)
        .connect(SOURCE, OUT)
        .connect(POLE, OUT)
        .set_output(OUT);
    h.submit(g).unwrap();
    let out = crate::common::render(&mut a, BLOCKS as usize, frames, 2).concat();
    (out, h)
}

/// A one-pole fed by the device, a steady 0.25 on two channels but for
/// block [`BAD`], into the output.
fn render_from_the_device(exec: ExecMode, frames: usize, fault: Fault) -> (Vec<f32>, EngineHandle) {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    let mut g = GraphDesc::new();
    g.add(POLE, 2, 2, OnePole::new(0.2, 2))
        .set_input(POLE)
        .set_output(POLE);
    h.submit(g).unwrap();
    let mut all = Vec::new();
    for block in 0..BLOCKS {
        let mut left = vec![0.25f32; frames];
        let right = left.clone();
        match fault {
            Fault::Sample(bad) if block == BAD => left[AT.min(frames - 1)] = bad,
            Fault::Zeros if block == BAD => left.fill(0.0),
            _ => {}
        }
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        a.process(&[&left, &right], &mut [&mut l, &mut r], frames);
        all.extend(l);
        all.extend(r);
    }
    (all, h)
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

const MODES: [ExecMode; 2] = [ExecMode::Serial, ExecMode::Parallel { workers: 4 }];
const BAD_VALUES: [f32; 3] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

/// One bad sample from a node: the engine's output is, bit for bit, what
/// it is when the node puts out a block of zeros instead (so every block
/// is finite, the one-pole after it never saw the sample, the bad block
/// adds nothing and sound resumes on the next), and the node's meter
/// counts one block.
#[test]
fn a_non_finite_block_from_a_node_is_zeros_and_is_counted() {
    for exec in MODES {
        for frames in [64, 63, 1] {
            let (zeros, h) = render_from_a_node(exec, frames, Fault::Zeros);
            assert!(zeros.iter().all(|x| x.is_finite()));
            assert!(zeros.iter().rev().take(frames).all(|&x| x > 0.25));
            assert_eq!(h.layout().meter(SOURCE).unwrap().non_finite(), 0);
            for bad in BAD_VALUES {
                let what = format!("{exec:?}, {frames} frames, {bad}");
                let (out, h) = render_from_a_node(exec, frames, Fault::Sample(bad));
                assert!(out.iter().all(|x| x.is_finite()), "{what}: finite");
                assert_eq!(bits(&out), bits(&zeros), "{what}");
                let count = |id| h.layout().meter(id).unwrap().non_finite();
                assert_eq!(
                    [count(SOURCE), count(POLE), count(OUT)],
                    [1, 0, 0],
                    "{what}: counted on the node that made it"
                );
                assert_eq!(h.stats().non_finite_inputs, 0, "{what}");
            }
        }
    }
}

/// The same from a device input: the channel enters the graph as zeros
/// for that block, and the engine's stats count one block.
#[test]
fn a_non_finite_block_from_the_device_is_zeros_and_is_counted() {
    for exec in MODES {
        for frames in [64, 63, 1] {
            let (zeros, h) = render_from_the_device(exec, frames, Fault::Zeros);
            assert!(zeros.iter().rev().take(frames).all(|&x| x > 0.0));
            assert_eq!(h.stats().non_finite_inputs, 0);
            for bad in BAD_VALUES {
                let what = format!("{exec:?}, {frames} frames, {bad}");
                let (out, h) = render_from_the_device(exec, frames, Fault::Sample(bad));
                assert!(out.iter().all(|x| x.is_finite()), "{what}: finite");
                assert_eq!(bits(&out), bits(&zeros), "{what}");
                assert_eq!(h.stats().non_finite_inputs, 1, "{what}");
                assert_eq!(h.layout().meter(POLE).unwrap().non_finite(), 0, "{what}");
            }
        }
    }
}
