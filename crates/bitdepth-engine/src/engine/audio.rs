//! The device side: `process` runs one callback's worth of audio.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use super::collector::Collector;
use super::command::Command;
use super::compile_env::SharedEnv;
use super::{EngineConfig, ExecMode};
use crate::exec::{run_parallel, run_serial, spawn_workers, PoolShared};
use crate::ring::{Consumer, Producer};
use crate::schedule::Scratch;
use crate::{simd, Schedule, Transport, UtilHistogram};

/// The worker pool, when running in parallel mode.
pub(super) struct Pool {
    pub shared: Arc<PoolShared>,
    pub workers: Vec<JoinHandle<()>>,
}

/// The audio side of an engine, driven by the device callback.
///
/// The thread calling [`AudioEngine::process`] is worker 0. In steady
/// state `process` does not allocate, free, lock or make syscalls (except
/// waking parked workers under a parking [`crate::WaitStrategy`]).
pub struct AudioEngine {
    pub(super) sample_rate: f64,
    pub(super) max_block: usize,
    pub(super) commands: Consumer<Command>,
    pub(super) retire: Producer<Box<Schedule>>,
    pub(super) current: Option<Box<Schedule>>,
    pub(super) pool: Option<Pool>,
    pub(super) scratch: Scratch,
    pub(super) transport: Transport,
    pub(super) notes_off: bool,
    /// The transport position after the last callback, for the handle.
    pub(super) position: Arc<AtomicU64>,
    /// Each device cycle's song frame and host time (see [`Self::process_at`]).
    pub(super) clock: Arc<crate::clock::Clock>,
    /// The host time the next `process` call's first sample plays at.
    anchor_host: Option<u64>,
    pub(super) compile_env: Arc<SharedEnv>,
    stats: Arc<UtilHistogram>,
    collector: Option<Collector>,
}

impl AudioEngine {
    pub(super) fn new(
        cfg: &EngineConfig,
        commands: Consumer<Command>,
        retire: Producer<Box<Schedule>>,
        retired: Consumer<Box<Schedule>>,
        stats: Arc<UtilHistogram>,
        compile_env: Arc<SharedEnv>,
        position: Arc<AtomicU64>,
    ) -> Self {
        let pool = match cfg.exec {
            ExecMode::Serial => None,
            ExecMode::Parallel { workers, wait } => {
                let shared = Arc::new(PoolShared::new(
                    workers.max(1) - 1,
                    wait,
                    cfg.hooks.on_worker_start.clone(),
                ));
                let workers = spawn_workers(&shared, cfg.max_channels);
                Some(Pool { shared, workers })
            }
        };
        Self {
            sample_rate: cfg.sample_rate,
            max_block: cfg.max_block,
            commands,
            retire,
            current: None,
            pool,
            scratch: Scratch::new(cfg.max_channels),
            transport: Transport::default(),
            notes_off: false,
            position,
            clock: Arc::default(),
            anchor_host: None,
            compile_env,
            stats,
            collector: Some(Collector::spawn(retired)),
        }
    }

    /// Render `frames` frames: adopt pending commands and schedules, copy
    /// `inputs` into the graph, run it, and write `outputs`. Calls longer
    /// than `max_block` run as several blocks (events land in the first
    /// `max_block` frames). A block that would cross the loop end is split
    /// there and the rest continues from the loop start, so each block's
    /// transport is exact. Missing channels read as silence; extra outputs
    /// are zeroed.
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        let start = Instant::now();
        self.intake(frames.min(self.max_block));
        if let Some(host) = self.anchor_host.take() {
            self.clock.publish(crate::clock::Anchor {
                frame: self.transport.position,
                host,
                playing: self.transport.playing,
            });
        }
        let mut offset = 0;
        while offset < frames {
            let n = self.next_block((frames - offset).min(self.max_block));
            self.block(inputs, outputs, offset, n);
            offset += n;
        }
        self.publish_position();
        if frames > 0 {
            let period = frames as f64 / self.sample_rate;
            self.stats.record(start.elapsed().as_secs_f64() / period);
        }
    }

    /// [`process`](Self::process) for a device cycle whose first sample
    /// plays at host time `host`: also publishes the cycle's anchor to
    /// the handle's [`clock`](crate::EngineHandle::clock).
    pub fn process_at(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
        host: u64,
    ) {
        self.anchor_host = Some(host);
        self.process(inputs, outputs, frames);
    }

    /// Whether every engine thread — each pool worker (current start hook
    /// run) and the collector — is up. Thread start-up allocates, so
    /// steady-state checks should begin after this is true.
    pub fn threads_ready(&self) -> bool {
        let workers = self.pool.as_ref().is_none_or(|p| p.shared.hooks_done());
        workers && self.collector.as_ref().is_some_and(Collector::started)
    }

    /// Transport at the next block.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// Generation of the running schedule (0 before the first swap).
    pub fn generation(&self) -> u64 {
        self.current.as_ref().map_or(0, |s| s.generation)
    }

    fn block(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], offset: usize, n: usize) {
        let Some(s) = self.current.as_deref() else {
            for out in outputs.iter_mut() {
                out[offset..offset + n].fill(0.0);
            }
            self.advance(n);
            return;
        };
        // SAFETY: between blocks only worker 0 touches the block info,
        // input buffers and slots; workers see them after the root push.
        unsafe {
            *s.block.ptr() = crate::schedule::BlockInfo {
                frames: n,
                transport: self.transport,
            };
            for (k, &b) in s.input_bufs.iter().enumerate() {
                let dst = s.arena.write(b, n);
                match inputs.get(k).and_then(|x| x.get(offset..offset + n)) {
                    Some(src) => dst.copy_from_slice(src),
                    None => dst.fill(0.0),
                }
                s.arena.set_silent(b, simd::peak(dst) == 0.0);
            }
        }
        match &self.pool {
            None => run_serial(s, &mut self.scratch),
            Some(p) => {
                let period = (n as f64 / self.sample_rate * 1e9) as u64;
                p.shared
                    .period_ns
                    .store(period, std::sync::atomic::Ordering::Relaxed);
                run_parallel(s, &p.shared, &mut self.scratch)
            }
        }
        for (k, out) in outputs.iter_mut().enumerate() {
            let Some(out) = out.get_mut(offset..offset + n) else {
                continue;
            };
            match s.output_bufs.get(k) {
                // SAFETY: every cluster finished (Acquire on `remaining`).
                Some(&b) => out.copy_from_slice(unsafe { s.arena.read(b, n) }),
                None => out.fill(0.0),
            }
        }
        self.advance(n);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Some(p) = self.pool.take() {
            p.shared.stop();
            for w in p.workers {
                let _ = w.join();
            }
        }
        self.current = None;
        self.collector = None;
    }
}
