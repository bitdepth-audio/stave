//! Harmony lane delivery is block-boundary exact and real-time safe.

use std::sync::{Arc, Mutex};

use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, GraphDesc, HarmonyContext, NodeId, ProcessContext, Processor,
    TransportCommand,
};
use stave_harmony::parse;

type Seen = Arc<Mutex<Vec<(u64, usize, Option<HarmonyContext>)>>>;

struct Capture(Seen);

impl Processor for Capture {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.0
            .lock()
            .unwrap()
            .push((cx.transport.position, cx.frames, cx.harmony));
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

#[test]
fn harmony_changes_cut_blocks_and_publish_the_value_at_each_start() {
    let (mut handle, mut audio) =
        Engine::new(EngineConfig::new(48_000.0, 64).with_exec(ExecMode::Serial));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut graph = GraphDesc::new();
    graph
        .add(NodeId(1), 0, 1, Capture(seen.clone()))
        .set_output(NodeId(1));
    handle.submit(graph).unwrap();

    let c = HarmonyContext::new(None, Some(&parse("C").unwrap()));
    let f = HarmonyContext::new(None, Some(&parse("F").unwrap()));
    assert!(handle.harmony(vec![(0, c), (100, f)].into_boxed_slice()));
    assert!(handle.transport(TransportCommand::Locate(0)));
    assert!(handle.transport(TransportCommand::Play));

    let mut out = [0.0f32; 128];
    audio.process(&[], &mut [&mut out], 128);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![(0, 64, Some(c)), (64, 36, Some(c)), (100, 28, Some(f))]
    );
}
