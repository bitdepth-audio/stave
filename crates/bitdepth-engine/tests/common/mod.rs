//! Test processors and helpers shared by the integration tests.
#![allow(dead_code)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_engine::automation::{Automated, LaneReader};
use bitdepth_engine::{AudioEngine, Delay, EventKind, Gain, ProcessContext, Processor};

/// Deterministic noise source (xorshift), one stream per seed.
pub struct Noise {
    state: u32,
}

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self {
            state: seed.wrapping_mul(2_654_435_761) | 1,
        }
    }
}

impl Processor for Noise {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 17;
            self.state ^= self.state << 5;
            let x = (self.state >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            for (c, out) in cx.outputs.iter_mut().enumerate() {
                out[i] = x * (1.0 + c as f32 * 0.25);
            }
        }
    }
}

/// A plug-in that delays its input by `latency` samples and reports it.
pub struct Latent {
    line: Delay,
    latency: u32,
}

impl Latent {
    pub fn new(channels: usize, latency: u32) -> Self {
        Self {
            line: Delay::new(channels, latency as usize),
            latency,
        }
    }
}

impl Processor for Latent {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn latency(&self) -> u32 {
        self.latency
    }
    fn tail(&self) -> Option<u32> {
        Some(0)
    }
    fn reset(&mut self) {
        self.line.clear();
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.line.run(cx.inputs, cx.outputs, cx.frames);
    }
}

/// Counts blocks processed and outputs the count on every channel.
pub struct Counter {
    pub count: u32,
}

impl Processor for Counter {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.count += 1;
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(self.count as f32);
        }
    }
}

/// One-pole lowpass with state, mixing input channels `c % inputs`.
pub struct OnePole {
    coef: f32,
    state: Vec<f32>,
}

impl OnePole {
    pub fn new(coef: f32, channels: usize) -> Self {
        Self {
            coef,
            state: vec![0.0; channels],
        }
    }
}

impl Processor for OnePole {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        Some(64)
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let input = cx.inputs[c % cx.inputs.len()];
            let st = &mut self.state[c];
            for i in 0..cx.frames {
                *st += self.coef * (input[i] - *st);
                out[i] = *st;
            }
        }
    }
}

/// Counts `process` calls in a shared atomic; passes input through.
pub struct Probe {
    pub calls: Arc<AtomicU32>,
}

impl Processor for Probe {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        Some(0)
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            match cx.inputs.get(c) {
                Some(i) => out[..cx.frames].copy_from_slice(&i[..cx.frames]),
                None => out[..cx.frames].fill(0.0),
            }
        }
    }
}

/// Render `blocks` blocks of `frames` frames to `channels` outputs,
/// returning each channel's concatenated samples.
pub fn render(
    audio: &mut AudioEngine,
    blocks: usize,
    frames: usize,
    channels: usize,
) -> Vec<Vec<f32>> {
    let mut all = vec![Vec::with_capacity(blocks * frames); channels];
    let mut bufs = vec![vec![0.0f32; frames]; channels];
    for _ in 0..blocks {
        let mut outs: Vec<&mut [f32]> = bufs.iter_mut().map(|b| b.as_mut_slice()).collect();
        audio.process(&[], &mut outs, frames);
        for (a, b) in all.iter_mut().zip(&bufs) {
            a.extend_from_slice(b);
        }
    }
    all
}

/// Render 64-frame stereo blocks until a pool worker has run some of the
/// graph's work, and return how many blocks that took. After each block
/// `note` adds the [`thread_tag`]s of the threads the work ran on; a
/// second tag is a worker's.
///
/// Whether a worker takes a piece of any one block is the scheduler's
/// call (on a loaded machine the audio thread can finish a block alone),
/// so no fixed number of blocks proves or disproves that workers help.
/// Ten seconds of blocks with none helping does: that panics.
pub fn render_until_helped(
    audio: &mut AudioEngine,
    mut note: impl FnMut(&mut HashSet<usize>),
) -> usize {
    let give_up = Instant::now() + Duration::from_secs(10);
    let mut threads = HashSet::new();
    let mut blocks = 0;
    while threads.len() < 2 {
        assert!(
            Instant::now() < give_up,
            "no pool worker ran any of the graph in {blocks} blocks"
        );
        render(audio, 1, 64, 2);
        blocks += 1;
        note(&mut threads);
    }
    blocks
}

thread_local! {
    static THREAD_TAG: u8 = const { 0 };
}

/// A number unique to the calling thread (the address of a thread-local).
pub fn thread_tag() -> usize {
    THREAD_TAG.with(|t| std::ptr::from_ref(t) as usize)
}

/// The fan-out shared between `Fan`'s tasks: each task writes only its
/// own `frames`-long part.
struct Parts(*mut f32);
// SAFETY: tasks write disjoint ranges; the processor reads them only
// after `run` returned (every task done).
unsafe impl Sync for Parts {}

impl Parts {
    /// Read through `&self`, so closures capture the `Sync` wrapper.
    fn get(&self) -> *mut f32 {
        self.0
    }
}

/// Fans each output channel out over `tasks` pool tasks: task `t` writes
/// `input * (t + 1) / tasks` (through a soft clip) into its own part,
/// optionally fanning out again inside the task, and busy-waits `spin`.
/// The parts are then summed in task order, so the output is the same
/// bits however the tasks were spread. Counts every task run in `hits`
/// and records the thread that ran each task last in `threads`.
pub struct Fan {
    pub tasks: u32,
    pub spin: std::time::Duration,
    pub nested: bool,
    parts: Vec<f32>,
    pub hits: Arc<[AtomicU32]>,
    pub threads: Arc<[std::sync::atomic::AtomicUsize]>,
}

impl Fan {
    pub fn new(tasks: u32, spin_us: u64) -> Self {
        Self {
            tasks,
            spin: std::time::Duration::from_micros(spin_us),
            nested: false,
            parts: Vec::new(),
            hits: (0..tasks).map(|_| AtomicU32::new(0)).collect(),
            threads: (0..tasks)
                .map(|_| std::sync::atomic::AtomicUsize::new(0))
                .collect(),
        }
    }

    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }
}

impl Processor for Fan {
    fn prepare(&mut self, _: f64, max_block: usize) {
        self.parts = vec![0.0; self.tasks as usize * max_block];
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let (n, tasks) = (cx.frames, self.tasks);
        let pool = cx.pool;
        for c in 0..cx.outputs.len() {
            let input: &[f32] = cx
                .inputs
                .get(c % cx.inputs.len().max(1))
                .map_or(&[], |x| &x[..n]);
            let parts = Parts(self.parts.as_mut_ptr());
            let (hits, threads, spin, nested) = (&self.hits, &self.threads, self.spin, self.nested);
            let task = |t: u32| {
                let start = std::time::Instant::now();
                // SAFETY: task `t` owns part `t` (see `Parts`).
                let part =
                    unsafe { std::slice::from_raw_parts_mut(parts.get().add(t as usize * n), n) };
                let k = (t + 1) as f32 / tasks as f32;
                for (i, p) in part.iter_mut().enumerate() {
                    let x = input.get(i).copied().unwrap_or(0.25) * k;
                    *p = x / (1.0 + x.abs());
                }
                if nested {
                    pool.run(2, &|_| {});
                }
                hits[t as usize].fetch_add(1, Ordering::Relaxed);
                threads[t as usize].store(thread_tag(), Ordering::Relaxed);
                while start.elapsed() < spin {
                    std::hint::spin_loop();
                }
            };
            pool.run(tasks, &task);
            let out = &mut cx.outputs[c][..n];
            out.fill(0.0);
            for t in 0..tasks as usize {
                for (o, p) in out.iter_mut().zip(&self.parts[t * n..(t + 1) * n]) {
                    *o += *p;
                }
            }
        }
    }
}

/// Outputs zeros and ignores its inputs.
pub struct Silence;

impl Processor for Silence {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        Some(0)
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

/// Plays `data` (one `Vec` per channel) so that sample 0 sounds at
/// timeline sample `start`, following the transport. Silent while stopped
/// and outside the clip; outputs past `data`'s channels are zeroed.
pub struct Clip {
    data: Arc<[Vec<f32>]>,
    start: u64,
}

impl Clip {
    pub fn new(data: Arc<[Vec<f32>]>, start: u64) -> Self {
        Self { data, start }
    }
}

impl Processor for Clip {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let (frames, pos) = (cx.frames, cx.transport.position);
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let out = &mut out[..frames];
            out.fill(0.0);
            let Some(src) = self.data.get(c).filter(|_| cx.transport.playing) else {
                continue;
            };
            // Overlap of [pos, pos+frames) with [start, start+len).
            let lo = pos.max(self.start);
            let hi = (pos + frames as u64).min(self.start + src.len() as u64);
            if lo < hi {
                let (o, s, n) = (
                    (lo - pos) as usize,
                    (lo - self.start) as usize,
                    (hi - lo) as usize,
                );
                out[o..o + n].copy_from_slice(&src[s..s + n]);
            }
        }
    }
}

/// A gain that follows an automation lane per sample while the transport
/// plays and the lane is active, the lane's normalized value going through
/// `map` to a linear gain. Otherwise it applies its manual gain, which a
/// [`Gain::PARAM_GAIN`] event sets for the block and which stays at the
/// last automated value when automation stops applying.
pub struct AutoGain {
    gain: f32,
    values: Automated,
    map: fn(f32) -> f32,
    sample_rate: f64,
}

impl AutoGain {
    pub fn new(gain: f32, lane: LaneReader, map: fn(f32) -> f32) -> Self {
        Self {
            gain,
            values: Automated::new(lane),
            map,
            sample_rate: 0.0,
        }
    }
}

impl Processor for AutoGain {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        self.values.prepare(max_block);
    }
    fn tail(&self) -> Option<u32> {
        Some(0)
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        let curve = self.values.block(&cx.transport, self.sample_rate, frames);
        if curve.is_none() {
            for ev in cx.events {
                if let EventKind::Param {
                    index: Gain::PARAM_GAIN,
                    value,
                } = ev.kind
                {
                    self.gain = value as f32;
                }
            }
        }
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            for (i, o) in out[..frames].iter_mut().enumerate() {
                let g = curve.map_or(self.gain, |v| (self.map)(v[i]));
                *o = cx.inputs.get(c).map_or(0.0, |x| x[i]) * g;
            }
        }
        if let Some(&last) = curve.and_then(|v| v.last()) {
            self.gain = (self.map)(last);
        }
    }
}

/// Channel data whose sample `i` is `i` (exact in f32 up to 2^24): a
/// [`Clip`] over it at timeline 0 outputs its own transport position.
pub fn ramp(len: usize) -> std::sync::Arc<[Vec<f32>]> {
    vec![(0..len).map(|i| i as f32).collect::<Vec<f32>>()].into()
}

/// The timeline position of each of `n` frames played from `from` with
/// loop region `region`: wraps to its start on reaching its end from
/// before it, plays on from at or past its end.
pub fn looped_positions(from: u64, region: Option<(u64, u64)>, n: usize) -> Vec<u64> {
    let mut p = from;
    (0..n)
        .map(|_| {
            let here = p;
            p += 1;
            if let Some((start, end)) = region {
                if p == end {
                    p = start;
                }
            }
            here
        })
        .collect()
}
