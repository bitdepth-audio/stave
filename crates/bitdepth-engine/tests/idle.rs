//! Idle-skip, events, transport and meters.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use bitdepth_engine::{
    ClipPlayer, Engine, EngineConfig, Event, EventKind, Gain, GraphDesc, NodeId, ProcessContext, Processor, Silence,
    TransportCommand,
};
use common::{render, Probe};

#[test]
fn silent_chain_is_skipped_until_events() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let calls = Arc::new(AtomicU32::new(0));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Silence)
        .add(NodeId(2), 1, 1, Probe { calls: calls.clone() })
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    render(&mut a, 10, 64, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 0, "silent input, tail 0: never called");
    h.send_event(NodeId(2), Event::new(5, EventKind::Param { index: 0, value: 1.0 }));
    render(&mut a, 3, 64, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1, "an event wakes it for one block");
}

/// Records the events it receives.
struct Recorder(Arc<std::sync::Mutex<Vec<Event>>>);

impl Processor for Recorder {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.0.lock().unwrap().extend_from_slice(cx.events);
    }
}

#[test]
fn events_arrive_sorted_and_stop_sends_notes_off() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Recorder(seen.clone())).set_output(NodeId(1));
    h.submit(g).unwrap();
    let on = |f| Event::new(f, EventKind::NoteOn { channel: 0, key: 60, velocity: 1.0 });
    h.send_event(NodeId(1), on(40));
    h.send_event(NodeId(1), on(3));
    h.send_event(NodeId(1), on(500)); // clamped into the block
    render(&mut a, 1, 64, 1);
    let frames: Vec<u32> = seen.lock().unwrap().iter().map(|e| e.frame).collect();
    assert_eq!(frames, vec![3, 40, 63]);
    seen.lock().unwrap().clear();
    h.transport(TransportCommand::Stop);
    render(&mut a, 1, 64, 1);
    assert_eq!(seen.lock().unwrap().as_slice(), &[Event::new(0, EventKind::AllNotesOff)]);
}

#[test]
fn expression_reaches_the_node_at_its_frame_and_wakes_it() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Recorder(seen.clone())).set_output(NodeId(1));
    h.submit(g).unwrap();
    let sustain = EventKind::Cc { channel: 0, cc: bitdepth_engine::event::cc::SUSTAIN, value: 1.0 };
    let bend = EventKind::PitchBend { channel: 2, value: -0.5 };
    let pressure = EventKind::Pressure { channel: 0, value: 0.25 };
    h.send_event(NodeId(1), Event::new(30, bend));
    h.send_event(NodeId(1), Event::new(7, sustain));
    h.send_event(NodeId(1), Event::new(50, pressure));
    render(&mut a, 1, 64, 1);
    assert_eq!(seen.lock().unwrap().as_slice(), &[Event::new(7, sustain), Event::new(30, bend), Event::new(50, pressure)]);
}

#[test]
fn clip_follows_transport_and_meters_peak() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let clip: Arc<[Vec<f32>]> = vec![vec![0.5f32; 100]].into();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, ClipPlayer::new(clip, 32))
        .add(NodeId(2), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    assert_eq!(render(&mut a, 2, 64, 1)[0].iter().sum::<f32>(), 0.0, "stopped");
    h.transport(TransportCommand::Locate(0));
    h.transport(TransportCommand::Play);
    let out = render(&mut a, 3, 64, 1);
    assert_eq!(out[0][31], 0.0);
    assert_eq!(out[0][32], 0.5);
    assert_eq!(out[0][131], 0.5);
    assert_eq!(out[0][132], 0.0);
    assert_eq!(h.take_peak(NodeId(2)), Some(0.5));
    assert_eq!(h.take_peak(NodeId(2)), Some(0.0), "take resets");
    assert!(h.stats().blocks >= 5);
}
