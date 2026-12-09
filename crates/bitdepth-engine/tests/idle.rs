//! Idle-skip, events, transport and meters.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::common::{render, Clip, Probe, Silence};
use bitdepth_engine::{
    Engine, EngineConfig, Event, EventKind, Gain, GraphDesc, NodeId, ProcessContext, Processor,
    TransportCommand,
};

#[test]
fn silent_chain_is_skipped_until_events() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let calls = Arc::new(AtomicU32::new(0));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Silence)
        .add(
            NodeId(2),
            1,
            1,
            Probe {
                calls: calls.clone(),
            },
        )
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    render(&mut a, 10, 64, 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "silent input, tail 0: never called"
    );
    h.send_event(
        NodeId(2),
        Event::new(
            5,
            EventKind::Param {
                index: 0,
                value: 1.0,
            },
        ),
    );
    render(&mut a, 3, 64, 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an event wakes it for one block"
    );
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
    g.add(NodeId(1), 0, 1, Recorder(seen.clone()))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    let on = |f| {
        Event::new(
            f,
            EventKind::NoteOn {
                channel: 0,
                key: 60,
                velocity: 1.0,
            },
        )
    };
    h.send_event(NodeId(1), on(40));
    h.send_event(NodeId(1), on(3));
    h.send_event(NodeId(1), on(500)); // clamped into the block
    render(&mut a, 1, 64, 1);
    let frames: Vec<u32> = seen.lock().unwrap().iter().map(|e| e.frame).collect();
    assert_eq!(frames, vec![3, 40, 63]);
    seen.lock().unwrap().clear();
    h.transport(TransportCommand::Stop);
    render(&mut a, 1, 64, 1);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[Event::new(0, EventKind::AllNotesOff)]
    );
}

#[test]
fn expression_reaches_the_node_at_its_frame_and_wakes_it() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Recorder(seen.clone()))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    let sustain = EventKind::Cc {
        channel: 0,
        cc: bitdepth_engine::event::cc::SUSTAIN,
        value: 1.0,
    };
    let bend = EventKind::PitchBend {
        channel: 2,
        value: -0.5,
    };
    let pressure = EventKind::Pressure {
        channel: 0,
        value: 0.25,
    };
    h.send_event(NodeId(1), Event::new(30, bend));
    h.send_event(NodeId(1), Event::new(7, sustain));
    h.send_event(NodeId(1), Event::new(50, pressure));
    render(&mut a, 1, 64, 1);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[
            Event::new(7, sustain),
            Event::new(30, bend),
            Event::new(50, pressure)
        ]
    );
}

#[test]
fn clip_follows_transport_and_meters_peak() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let clip: Arc<[Vec<f32>]> = vec![vec![0.5f32; 100]].into();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Clip::new(clip, 32))
        .add(NodeId(2), 1, 1, Gain::new(1.0))
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    assert_eq!(
        render(&mut a, 2, 64, 1)[0].iter().sum::<f32>(),
        0.0,
        "stopped"
    );
    h.transport(TransportCommand::Locate(0));
    h.transport(TransportCommand::Play);
    let out = render(&mut a, 3, 64, 1);
    assert_eq!(out[0][31], 0.0);
    assert_eq!(out[0][32], 0.5);
    assert_eq!(out[0][131], 0.5);
    assert_eq!(out[0][132], 0.0);
    let meter = h.layout().meter(NodeId(2)).expect("node 2 is metered");
    assert_eq!(meter.take(), 0.5);
    assert_eq!(meter.take(), 0.0, "take resets");
    assert!(h.stats().blocks >= 5);
}

/// An instrument-like node: infinite tail, counts its calls, silent unless
/// `loud`, and opts into sleeping when `sleepy`.
struct Hush {
    calls: Arc<AtomicU32>,
    loud: bool,
    sleepy: bool,
}

impl Processor for Hush {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn may_sleep(&self, _: &bitdepth_engine::Transport) -> bool {
        self.sleepy
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let v = if self.loud { 0.5 } else { 0.0 };
        for o in cx.outputs.iter_mut() {
            o[..cx.frames].fill(v);
        }
    }
}

/// Blocks of 1024 frames until well past the sleep threshold (2^17 frames).
const BLOCKS: usize = 200;

fn hush(
    loud: bool,
    sleepy: bool,
) -> (
    bitdepth_engine::EngineHandle,
    bitdepth_engine::AudioEngine,
    Arc<AtomicU32>,
) {
    let (mut h, a) = Engine::new(EngineConfig::new(48_000.0, 1024));
    let calls = Arc::new(AtomicU32::new(0));
    let mut g = GraphDesc::new();
    g.add(
        NodeId(1),
        0,
        1,
        Hush {
            calls: calls.clone(),
            loud,
            sleepy,
        },
    )
    .set_output(NodeId(1));
    h.submit(g).unwrap();
    (h, a, calls)
}

#[test]
fn an_inaudible_node_that_may_sleep_sleeps_and_wakes_on_events_and_transport() {
    let (mut h, mut a, calls) = hush(false, true);
    render(&mut a, BLOCKS, 1024, 1);
    let awake = calls.load(Ordering::Relaxed);
    assert!(
        awake < 140,
        "asleep after about 2^17 frames of silence: {awake} calls"
    );
    render(&mut a, 20, 1024, 1);
    assert_eq!(calls.load(Ordering::Relaxed), awake, "stays asleep");
    h.send_event(
        NodeId(1),
        Event::new(
            0,
            EventKind::NoteOn {
                channel: 0,
                key: 60,
                velocity: 1.0,
            },
        ),
    );
    render(&mut a, 1, 1024, 1);
    assert_eq!(calls.load(Ordering::Relaxed), awake + 1, "a note wakes it");
    let before = calls.load(Ordering::Relaxed);
    h.transport(TransportCommand::Play);
    render(&mut a, 3, 1024, 1);
    assert!(
        calls.load(Ordering::Relaxed) >= before + 3,
        "the transport starting wakes it and keeps it awake"
    );
}

#[test]
fn nodes_that_sound_or_do_not_opt_in_never_sleep() {
    for (loud, sleepy) in [(true, true), (false, false)] {
        let (_h, mut a, calls) = hush(loud, sleepy);
        render(&mut a, BLOCKS, 1024, 1);
        assert_eq!(
            calls.load(Ordering::Relaxed) as usize,
            BLOCKS,
            "loud {loud}, may sleep {sleepy}: runs every block"
        );
    }
}

/// Silence into a loud effect (noise from nothing) that does not opt in to sleeping.
fn noisy_effect() -> (
    bitdepth_engine::EngineHandle,
    bitdepth_engine::AudioEngine,
    Arc<AtomicU32>,
) {
    let (mut h, a) = Engine::new(EngineConfig::new(48_000.0, 1024));
    let calls = Arc::new(AtomicU32::new(0));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Silence)
        .add(
            NodeId(2),
            1,
            1,
            Hush {
                calls: calls.clone(),
                loud: true,
                sleepy: false,
            },
        )
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    (h, a, calls)
}

#[test]
fn stopped_effects_fed_silence_sleep_even_when_audible_and_wake_on_play() {
    let (mut h, mut a, calls) = noisy_effect();
    // 2^19 frames = 512 blocks of 1024.
    render(&mut a, 500, 1024, 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        500,
        "audible and stopped: runs until the stopped-sleep limit"
    );
    render(&mut a, 100, 1024, 1);
    let asleep = calls.load(Ordering::Relaxed);
    assert!(
        asleep <= 514,
        "asleep past ~2^19 frames of silent input while stopped: {asleep} calls"
    );
    let out = render(&mut a, 5, 1024, 1);
    assert_eq!(calls.load(Ordering::Relaxed), asleep, "stays asleep");
    assert!(
        out[0].iter().all(|&x| x == 0.0),
        "a sleeping node outputs silence"
    );
    h.transport(TransportCommand::Play);
    render(&mut a, 600, 1024, 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        asleep + 600,
        "playing: wakes and never sleeps on this rule"
    );
}

/// Fills its output with one value, counts its calls, and says it may
/// sleep.
struct Fills {
    value: f32,
    calls: Arc<AtomicU32>,
}

impl Processor for Fills {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn may_sleep(&self, _: &bitdepth_engine::Transport) -> bool {
        true
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(self.value);
        }
    }
}

/// A node whose every block is NaN or infinity is heard as silence (the
/// node after it is not run, the device gets zeros), has every block
/// counted, and is not put to sleep as an inaudible node would be: it
/// runs on, well past the time a quiet sleeper is given, so it can
/// recover. At a block length that is a multiple of eight and at ones
/// that are not.
#[test]
fn a_node_that_is_never_finite_is_silence_downstream_and_stays_awake() {
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for frames in [64usize, 63, 8] {
            let what = format!("{value} over {frames} frames");
            // Past `SLEEP_AFTER` (2^17 frames) of inaudible output.
            let blocks = (1usize << 17) / frames + 16;
            let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
            let (made, heard) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
            let mut g = GraphDesc::new();
            let fills = Fills {
                value,
                calls: made.clone(),
            };
            let probe = Probe {
                calls: heard.clone(),
            };
            g.add(NodeId(1), 0, 1, fills)
                .add(NodeId(2), 1, 1, probe)
                .connect(NodeId(1), NodeId(2))
                .set_output(NodeId(2));
            h.submit(g).unwrap();
            let out = render(&mut a, blocks, frames, 1);
            assert!(out[0].iter().all(|x| x.to_bits() == 0), "{what}: zeros out");
            assert_eq!(heard.load(Ordering::Relaxed), 0, "{what}: silence after it");
            assert_eq!(
                made.load(Ordering::Relaxed) as usize,
                blocks,
                "{what}: awake"
            );
            let meter = h.layout().meter(NodeId(1)).unwrap();
            assert_eq!(meter.non_finite() as usize, blocks, "{what}: counted");
            assert_eq!(meter.take(), 0.0, "{what}: no peak");
        }
    }
}
