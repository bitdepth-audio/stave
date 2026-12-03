//! Inserts inside a real engine graph: input → insert → output.

mod common;

use bitdepth_engine::{AudioEngine, Engine, EngineConfig, Gain, GraphDesc, NodeId};
use bitdepth_plugins::Insert;
use common::{tone, vst3, BLOCK, RATE};

const INPUT: NodeId = NodeId(1);
const INSERT: NodeId = NodeId(2);
const OUTPUT: NodeId = NodeId(3);

/// input → (insert, on a track of `channels`) → output.
fn graph(plugin: Option<&str>, channels: usize) -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(INPUT, 2, channels, Gain::new(1.0)).set_input(INPUT);
    g.add(OUTPUT, channels, 2, Gain::new(1.0))
        .set_output(OUTPUT);
    match plugin {
        Some(name) => {
            let (p, _control) = Insert::open(&vst3(name), RATE, BLOCK).expect("opens");
            // The control may drop here: the processor keeps the plugin open.
            g.add(INSERT, channels, channels, p)
                .connect(INPUT, INSERT)
                .connect(INSERT, OUTPUT);
        }
        None => {
            g.connect(INPUT, OUTPUT);
        }
    }
    g
}

/// The output's peak over `blocks` blocks of a stereo tone.
fn peak(a: &mut AudioEngine, blocks: usize) -> f32 {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut peak = 0.0f32;
    for b in 0..blocks {
        let x = tone(b * BLOCK, BLOCK);
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        a.process(&[&x, &x], &mut outs, BLOCK);
        peak = l.iter().chain(&r).fold(peak, |m, s| m.max(s.abs()));
    }
    peak
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn anvil_processes_audio_in_an_engine_graph() {
    for channels in [2, 1] {
        let (mut h, mut a) = Engine::new(EngineConfig::new(RATE, BLOCK));
        h.submit(graph(Some("BitdepthAnvil"), channels))
            .expect("compiles");
        let p = peak(&mut a, 40);
        assert!(
            p > 1e-3 && p.is_finite(),
            "{channels}-channel track: peak {p}"
        );
    }
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn plugin_latency_reaches_the_compile_report() {
    let (mut h, _a) = Engine::new(EngineConfig::new(RATE, BLOCK));
    let dry = h.submit(graph(None, 2)).expect("compiles").output_latency;
    let (mut h, _a) = Engine::new(EngineConfig::new(RATE, BLOCK));
    let wet = h
        .submit(graph(Some("BitdepthMultibandComp"), 2))
        .expect("compiles")
        .output_latency;
    assert_eq!(dry, 0);
    assert!(wet > 0, "MultibandComp reports latency");
    let (p, _c) = Insert::open(&vst3("BitdepthMultibandComp"), RATE, BLOCK).unwrap();
    assert_eq!(wet - dry, bitdepth_engine::Processor::latency(&p));
}
