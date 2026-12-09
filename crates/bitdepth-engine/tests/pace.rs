//! `ExecMode::Auto`: light blocks leave the workers asleep, a heavy one
//! brings them back, and the output is the serial engine's bits through
//! every switch.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{Noise, OnePole};
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext,
    Processor, TransportCommand,
};

const FRAMES: usize = 512;
const RATE: f64 = 48_000.0;

/// Passes its input at half gain after spinning for as many microseconds
/// as the test last set.
struct Load {
    micros: Arc<AtomicU64>,
}

impl Processor for Load {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let until = Instant::now() + Duration::from_micros(self.micros.load(Ordering::Relaxed));
        for (out, input) in cx.outputs.iter_mut().zip(cx.inputs) {
            for (o, x) in out[..cx.frames].iter_mut().zip(&input[..cx.frames]) {
                *o = *x * 0.5;
            }
        }
        while Instant::now() < until {
            std::hint::spin_loop();
        }
    }
}

/// Six noise tracks, each filtered, into a mix that carries the load.
fn graph(micros: &Arc<AtomicU64>) -> GraphDesc {
    let mut g = GraphDesc::new();
    let (sum, load) = (NodeId(1), NodeId(2));
    g.add(sum, 2, 2, Gain::new(0.5));
    g.add(
        load,
        2,
        2,
        Load {
            micros: micros.clone(),
        },
    );
    g.connect(sum, load).set_output(load);
    for t in 0..6u64 {
        let (source, filter) = (NodeId(10 + t), NodeId(20 + t));
        g.add(source, 0, 2, Noise::new(t as u32 + 1))
            .add(filter, 2, 2, OnePole::new(0.2 + t as f32 * 0.1, 2))
            .connect(source, filter)
            .connect(filter, sum);
    }
    g
}

/// One block's output, as bits.
fn block(a: &mut AudioEngine) -> Vec<u32> {
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    a.process(&[], &mut [&mut l, &mut r], FRAMES);
    l.iter().chain(&r).map(|x| x.to_bits()).collect()
}

/// Blocks until `a.alone()` is `want`, at least one, or panic with `why`.
fn until(a: &mut AudioEngine, want: bool, why: &str, out: &mut Vec<Vec<u32>>) {
    let give_up = Instant::now() + Duration::from_secs(20);
    loop {
        out.push(block(a));
        if a.alone() == want {
            return;
        }
        assert!(Instant::now() < give_up, "{why}");
    }
}

#[test]
fn auto_leaves_and_recalls_the_workers_and_plays_the_serial_bits_throughout() {
    let micros = Arc::new(AtomicU64::new(0));
    let (mut h, mut a) =
        Engine::new(EngineConfig::new(RATE, FRAMES).with_exec(ExecMode::Auto { workers: 3 }));
    h.submit(graph(&micros)).unwrap();
    let mut out = Vec::new();
    out.push(block(&mut a));
    assert!(!a.alone(), "a new graph starts with the workers");
    until(
        &mut a,
        true,
        "light blocks never left the workers asleep",
        &mut out,
    );
    // Nine tenths of the period in one node: the next block is heavy.
    let period = Duration::from_secs_f64(FRAMES as f64 / RATE);
    micros.store(period.as_micros() as u64 * 9 / 10, Ordering::Relaxed);
    until(
        &mut a,
        false,
        "a heavy block never recalled the workers",
        &mut out,
    );
    for _ in 0..4 {
        out.push(block(&mut a));
        assert!(!a.alone(), "heavy blocks stay with the workers");
    }
    micros.store(0, Ordering::Relaxed);
    until(
        &mut a,
        true,
        "light again, the workers were never left",
        &mut out,
    );
    // A transport command is a restart: with the workers, the safe side.
    h.transport(TransportCommand::Play);
    out.push(block(&mut a));
    assert!(!a.alone(), "a transport command recalls the workers");
    until(&mut a, true, "light after the command", &mut out);

    // A caller in a hurry (a render) keeps the pool however light it is.
    a.hurry(true);
    for _ in 0..64 {
        out.push(block(&mut a));
        assert!(!a.alone(), "hurried blocks stay with the workers");
    }
    a.hurry(false);
    until(&mut a, true, "light after the hurry", &mut out);

    let (mut hs, mut serial) = Engine::new(EngineConfig::new(RATE, FRAMES));
    hs.submit(graph(&Arc::new(AtomicU64::new(0)))).unwrap();
    assert!(serial.alone());
    // No node reads the transport, so the serial engine needs no command.
    for (i, got) in out.iter().enumerate() {
        assert_eq!(*got, block(&mut serial), "block {i}");
    }
}

#[test]
fn parallel_never_runs_alone() {
    let micros = Arc::new(AtomicU64::new(0));
    let (mut h, mut a) =
        Engine::new(EngineConfig::new(RATE, FRAMES).with_exec(ExecMode::Parallel { workers: 3 }));
    h.submit(graph(&micros)).unwrap();
    for _ in 0..64 {
        block(&mut a);
        assert!(!a.alone());
    }
}
