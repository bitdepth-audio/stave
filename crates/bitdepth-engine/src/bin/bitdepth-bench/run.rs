//! Running one configuration against a fake device clock.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_engine::{CompileReport, Engine, EngineConfig, ExecMode, TransportCommand, UtilStats};

use crate::counters::Counters;
use crate::graphs::Shape;
use crate::priority;

pub const SAMPLE_RATE: f64 = 48_000.0;
const WARMUP_BLOCKS: usize = 50;

/// When the next block starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    /// At its deadline, sleeping until then like a device callback: the
    /// workers park between blocks and the caches cool.
    Device,
    /// As soon as the last one returned: the engine's cost with nothing
    /// else in it, for counting instructions and cycles.
    Free,
}

/// One row of results.
pub struct Row {
    pub graph: String,
    pub frames: usize,
    pub mode: &'static str,
    pub workers: usize,
    /// What the graph compiled to: nodes, clusters, buffers, PDC delays.
    pub compiled: CompileReport,
    pub stats: UtilStats,
    /// A processor panicked: the engine played silence.
    pub faulted: bool,
    pub blocks: usize,
    /// Measured blocks the engine ran on the calling thread alone.
    pub alone: usize,
    /// What the measured blocks cost the process, every thread.
    pub cost: Counters,
}

/// Run `shape` at `frames` under `exec` for `seconds` of audio, playing.
pub fn run(shape: Shape, frames: usize, exec: ExecMode, seconds: f64, clock: Clock) -> Row {
    let mut config = EngineConfig::new(SAMPLE_RATE, frames).with_exec(exec);
    priority::audio(frames, SAMPLE_RATE);
    config.hooks.on_worker_start = Arc::new(move |_| priority::audio(frames, SAMPLE_RATE));
    let (mut h, mut a) = Engine::new(config);
    let (graph, _lanes) = shape.build();
    let compiled = h.submit(graph).expect("bench graph compiles");
    h.transport(TransportCommand::Play);
    let mut bufs = [vec![0.0f32; frames], vec![0.0f32; frames]];
    let [l, r] = &mut bufs;
    let mut outs: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
    let period = Duration::from_secs_f64(frames as f64 / SAMPLE_RATE);
    let blocks = ((seconds * SAMPLE_RATE / frames as f64) as usize).max(20);

    let mut deadline = Instant::now();
    let mut tick = |a: &mut bitdepth_engine::AudioEngine, outs: &mut [&mut [f32]]| {
        if clock == Clock::Device {
            deadline += period;
            let now = Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            } else {
                deadline = now;
            }
        }
        a.process(&[], outs, frames);
    };
    // An Auto engine first plays its window on the pool: the rows show
    // it as it settles after that, alone or not.
    let settle = match exec {
        ExecMode::Auto { .. } => {
            (2.0 * ExecMode::AUTO_WINDOW * SAMPLE_RATE / frames as f64) as usize
        }
        _ => 0,
    };
    for _ in 0..WARMUP_BLOCKS.max(settle) {
        tick(&mut a, &mut outs);
    }
    h.reset_stats();
    let before = Counters::now();
    let mut alone = 0;
    for _ in 0..blocks {
        alone += usize::from(a.alone());
        tick(&mut a, &mut outs);
    }
    let cost = Counters::now().since(before);
    let stats = h.stats();
    let faulted = a.fault().is_some();
    let (mode, workers) = mode(exec);
    Row {
        graph: shape.name(),
        frames,
        mode,
        workers,
        compiled,
        stats,
        faulted,
        blocks,
        alone,
        cost,
    }
}

/// `exec` as a report names it, and its threads.
pub fn mode(exec: ExecMode) -> (&'static str, usize) {
    match exec {
        ExecMode::Serial => ("serial", 1),
        ExecMode::Parallel { workers } => ("parallel", workers),
        ExecMode::Auto { workers } => ("auto", workers),
    }
}
