//! A processor that panics does not hang the device callback: the block
//! returns, the engine plays silence, says which node it was, and calls
//! no processor again until a schedule without the one that panicked is
//! adopted.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use crate::common::{render, Noise, Probe};
use bitdepth_engine::{
    Engine, EngineConfig, Event, EventKind, ExecMode, Fault, GraphDesc, NodeId, ProcessContext,
    Processor,
};

/// Passes its input for `sound` blocks, then panics; counts every call
/// in `calls`.
struct Panics {
    blocks: u32,
    sound: u32,
    calls: Arc<AtomicU32>,
}

impl Panics {
    fn after(sound: u32, calls: &Arc<AtomicU32>) -> Self {
        Self {
            blocks: 0,
            sound,
            calls: calls.clone(),
        }
    }
}

impl Processor for Panics {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.blocks += 1;
        assert!(self.blocks <= self.sound, "the test's processor panics");
        for (out, input) in cx.outputs.iter_mut().zip(cx.inputs) {
            out[..cx.frames].copy_from_slice(&input[..cx.frames]);
        }
    }
}

const OUT: NodeId = NodeId(0);
const MODES: [ExecMode; 3] = [
    ExecMode::Serial,
    ExecMode::Parallel { workers: 2 },
    ExecMode::Parallel { workers: 4 },
];

/// Eight noise sources, each through its own node that panics in its
/// fourth block, into the output; every source also feeds it directly.
/// `panics` counts the eight's calls and `out` the output's.
fn graph(panics: &Arc<AtomicU32>, out: &Arc<AtomicU32>) -> GraphDesc {
    let mut g = GraphDesc::new();
    let out = Probe { calls: out.clone() };
    g.add(OUT, 2, 2, out).set_output(OUT);
    for k in 0..8u64 {
        let (source, node) = (NodeId(100 + k), NodeId(200 + k));
        g.add(source, 0, 2, Noise::new(k as u32 + 1));
        g.add(node, 2, 2, Panics::after(3, panics));
        g.connect(source, node);
        g.connect(node, OUT);
        g.connect(source, OUT);
    }
    g
}

/// Whether each of `blocks` blocks of 64 frames made any sound.
fn heard(a: &mut bitdepth_engine::AudioEngine, blocks: usize) -> Vec<bool> {
    (0..blocks)
        .map(|_| render(a, 1, 64, 2).concat().iter().any(|&x| x != 0.0))
        .collect()
}

#[test]
fn a_panicking_processor_silences_the_engine_and_never_hangs_it() {
    for exec in MODES {
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let (panics, out) = Default::default();
            let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
            h.submit(graph(&panics, &out)).unwrap();
            let heard = heard(&mut a, 8);
            let _ = done.send((heard, a.fault(), h.fault()));
        });
        let (heard, fault, told) = finished
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{exec:?}: the callback never returned"));
        assert!(
            matches!(fault, Some(Fault::Node(NodeId(200..=207)))),
            "{exec:?}: the engine blames {fault:?}"
        );
        assert_eq!(told, fault, "{exec:?}: the handle says the same");
        assert_eq!(
            heard,
            [true, true, true, false, false, false, false, false],
            "{exec:?}: sound before the panic, silence from it on"
        );
    }
}

/// From the panic on nothing of the schedule runs: not the node after the
/// one that panicked in the same block (it would read a buffer left half
/// written), and no node in the blocks that follow.
#[test]
fn after_a_panic_no_processor_is_called_again() {
    for exec in MODES {
        let (panics, out): (Arc<AtomicU32>, Arc<AtomicU32>) = Default::default();
        let calls = || (panics.load(Ordering::Relaxed), out.load(Ordering::Relaxed));
        let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
        h.submit(graph(&panics, &out)).unwrap();
        render(&mut a, 3, 64, 2);
        assert_eq!(calls(), (24, 3), "{exec:?}: three blocks of sound");
        render(&mut a, 1, 64, 2);
        let (panicked, after) = calls();
        // Serial: the first of the eight, and nothing after it. Parallel:
        // the ones other workers had already started.
        let most = if exec == ExecMode::Serial { 25 } else { 32 };
        assert!((25..=most).contains(&panicked), "{exec:?}: {panicked}");
        assert_eq!(after, 3, "{exec:?}: the output ran after a panic");
        render(&mut a, 4, 64, 2);
        assert_eq!(calls(), (panicked, 3), "{exec:?}: called while faulted");
    }
}

const SOURCE: NodeId = NodeId(1);
const BAD: NodeId = NodeId(2);

/// The events a [`Hears`] was given: note-ons, parameter changes and
/// `AllNotesOff`s.
#[derive(Default)]
struct Heard {
    notes: AtomicU32,
    params: AtomicU32,
    all_off: AtomicU32,
}

impl Heard {
    fn counts(&self) -> [u32; 3] {
        [&self.notes, &self.params, &self.all_off].map(|n| n.load(Ordering::Relaxed))
    }
}

/// Passes its input through and counts its events.
struct Hears(Arc<Heard>);

impl Processor for Hears {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for event in cx.events {
            let count = match event.kind {
                EventKind::NoteOn { .. } => &self.0.notes,
                EventKind::Param { .. } => &self.0.params,
                EventKind::AllNotesOff => &self.0.all_off,
                _ => continue,
            };
            count.fetch_add(1, Ordering::Relaxed);
        }
        for (out, input) in cx.outputs.iter_mut().zip(cx.inputs) {
            out[..cx.frames].copy_from_slice(&input[..cx.frames]);
        }
    }
}

/// The source through `bad` into the output, and beside it. Without
/// processors given, the running ones are kept.
fn chain(source: Option<Noise>, bad: Option<Option<Panics>>, out: Option<Hears>) -> GraphDesc {
    let mut g = GraphDesc::new();
    match source {
        Some(p) => g.add(SOURCE, 0, 2, p),
        None => g.keep(SOURCE, 0, 2),
    };
    match out {
        Some(p) => g.add(OUT, 2, 2, p),
        None => g.keep(OUT, 2, 2),
    };
    g.connect(SOURCE, OUT).set_output(OUT);
    if let Some(bad) = bad {
        match bad {
            Some(p) => g.add(BAD, 2, 2, p),
            None => g.keep(BAD, 2, 2),
        };
        g.connect(SOURCE, BAD).connect(BAD, OUT);
    }
    g
}

/// The fault stands while the processor that panicked is in the graph
/// (kept across a recompile, it is not called), and falls with it: taken
/// out, or replaced by a new processor, the sound returns. Of what was
/// sent to the other nodes meanwhile, the parameter changes arrive and
/// the notes do not: every node is told to stop its notes instead.
#[test]
fn a_schedule_without_the_faulted_processor_brings_the_sound_back() {
    for exec in MODES {
        let calls = Arc::new(AtomicU32::new(0));
        let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
        let first = Panics::after(3, &calls);
        let events = Arc::new(Heard::default());
        let out = Hears(events.clone());
        h.submit(chain(Some(Noise::new(1)), Some(Some(first)), Some(out)))
            .unwrap();
        assert_eq!(heard(&mut a, 4), [true, true, true, false], "{exec:?}");
        assert_eq!(h.fault(), Some(Fault::Node(BAD)), "{exec:?}");
        let note = EventKind::NoteOn {
            channel: 0,
            key: 60,
            velocity: 1.0,
        };
        let param = EventKind::Param {
            index: 0,
            value: 1.0,
        };
        assert!(h.send_event(OUT, Event::new(0, note)));
        assert!(h.send_event(OUT, Event::new(0, param)));

        // Recompiled with the faulted processor kept: still faulted.
        h.submit(chain(None, Some(None), None)).unwrap();
        assert_eq!(heard(&mut a, 2), [false, false], "{exec:?}: kept");
        assert_eq!(h.fault(), Some(Fault::Node(BAD)), "{exec:?}: kept");
        assert_eq!(calls.load(Ordering::Relaxed), 4, "{exec:?}: called again");
        assert_eq!(events.counts(), [0, 0, 0], "{exec:?}: kept");

        // A new processor in its place: the fault falls, and stands again
        // when that one panics.
        let second = Panics::after(2, &calls);
        h.submit(chain(None, Some(Some(second)), None)).unwrap();
        assert_eq!(heard(&mut a, 3), [true, true, false], "{exec:?}: replaced");
        assert_eq!(a.fault(), Some(Fault::Node(BAD)), "{exec:?}: replaced");
        assert_eq!(calls.load(Ordering::Relaxed), 7, "{exec:?}: replaced");
        assert_eq!(events.counts(), [0, 1, 1], "{exec:?}: replaced");
        assert!(h.send_event(OUT, Event::new(0, note)));

        // The node gone: sound, and no fault.
        h.submit(chain(None, None, None)).unwrap();
        assert_eq!(heard(&mut a, 2), [true, true], "{exec:?}: removed");
        assert_eq!((h.fault(), a.fault()), (None, None), "{exec:?}: removed");
        assert_eq!(calls.load(Ordering::Relaxed), 7, "{exec:?}: removed");
        assert_eq!(events.counts(), [0, 1, 2], "{exec:?}: removed");
    }
}

/// Fans four tasks out to the pool; in its `sound + 1`th block one of
/// them panics.
struct FansAPanic {
    blocks: u32,
    sound: u32,
}

impl Processor for FansAPanic {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.blocks += 1;
        let panics = self.blocks > self.sound;
        cx.pool.run(4, &|task| {
            assert!(!(panics && task == 2), "the test's task panics")
        });
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.5);
        }
    }
}

/// A task that panics, on whichever thread ran it, is its processor's
/// panic: the fault names the node that fanned out.
#[test]
fn a_fan_out_task_that_panics_faults_the_node_that_fanned_out() {
    for exec in MODES {
        let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
        let mut g = GraphDesc::new();
        let fans = FansAPanic {
            blocks: 0,
            sound: 2,
        };
        g.add(BAD, 0, 2, fans).set_output(BAD);
        h.submit(g).unwrap();
        assert_eq!(heard(&mut a, 4), [true, true, false, false], "{exec:?}");
        assert_eq!(h.fault(), Some(Fault::Node(BAD)), "{exec:?}");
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
