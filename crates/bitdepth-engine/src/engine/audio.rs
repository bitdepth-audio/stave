//! The device side: `process` runs one callback's worth of audio.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::thread::JoinHandle;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use super::collector::Collector;
use super::command::Command;
use super::compile_env::SharedEnv;
use super::guard::Guard;
use super::{EngineConfig, ExecMode, Fault, FaultCell};
use crate::degrade::{DegradeShared, Level};
use crate::exec::{run_parallel, run_serial, spawn_workers, PoolShared};
use crate::ftz::FlushToZero;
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
/// waking parked workers in [`ExecMode::Parallel`]).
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
    pub(super) fault: Arc<FaultCell>,
    /// The transport position after the last callback, for the handle.
    pub(super) position: Arc<AtomicU64>,
    /// Each device cycle's song frame and host time (see [`Self::process_at`]).
    pub(super) clock: Arc<crate::clock::Clock>,
    pub(super) compile_env: Arc<SharedEnv>,
    pub(super) stats: Arc<UtilHistogram>,
    collector: Option<Collector>,
    /// Graceful degradation on the device path (see [`crate::degrade`]).
    pub(super) guard: Guard,
    pub(super) degrade: Arc<DegradeShared>,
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
        let fault = Arc::new(FaultCell::new());
        let pool = match cfg.exec {
            ExecMode::Serial => None,
            ExecMode::Parallel { workers } => {
                let shared = Arc::new(PoolShared::new(
                    workers.max(1) - 1,
                    cfg.hooks.on_worker_start.clone(),
                    fault.clone(),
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
            fault,
            position,
            // `Engine::new` shares it with the handle.
            clock: Arc::default(),
            compile_env,
            stats,
            collector: Some(Collector::spawn(retired)),
            guard: Guard::new(cfg.sample_rate),
            // `Engine::new` shares it with the handle.
            degrade: Arc::default(),
        }
    }

    /// Render `frames` frames: adopt pending commands and schedules, copy
    /// `inputs` into the graph, run it, and write `outputs`. Calls longer
    /// than `max_block` run as several blocks (events land in the first
    /// `max_block` frames). A block that would cross the loop end is split
    /// there and the rest continues from the loop start, so each block's
    /// transport is exact. Missing channels read as silence; extra outputs
    /// are zeroed. The calling thread is in flush-to-zero mode for the
    /// length of the call ([`crate::ftz`]).
    ///
    /// This is the path for renders, which wait for every block: a block
    /// a device callback left to the workers ([`Self::process_at`]) is
    /// waited for and dropped first, and processors run at
    /// [`Level::Normal`].
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        // Per call: the device layer owns this thread, and whatever else
        // runs on it between callbacks may set the mode back.
        let _ftz = FlushToZero::engage();
        self.settle_flight();
        let start = Instant::now();
        self.intake(frames.min(self.max_block));
        let mut offset = 0;
        while offset < frames {
            let n = self.next_block((frames - offset).min(self.max_block));
            if self.begin_block(inputs, offset, n, Level::Normal) {
                self.run_block();
            }
            self.finish_block(outputs, offset, n);
            offset += n;
        }
        self.publish_position();
        if frames > 0 {
            let period = frames as f64 / self.sample_rate;
            self.stats.record(start.elapsed().as_secs_f64() / period);
        }
    }

    /// Render one device cycle whose first sample plays at host time
    /// `host` (nanoseconds, the device layer's output time): first
    /// publishes the cycle's song frame and `host` to the handle's
    /// [`clock`](super::EngineHandle::clock), so a timestamped controller
    /// message can be placed on the frame that was playing.
    ///
    /// Unlike [`process`](Self::process) this is deadline-aware and
    /// degrades instead of running late (see [`crate::degrade`]): a block
    /// the workers have not finished in time is covered by a smear of the
    /// last good audio and played when it is ready, the song waiting for
    /// it.
    pub fn process_at(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
        host: u64,
    ) {
        self.clock.publish(crate::clock::Anchor {
            frame: self.transport.position,
            host,
            playing: self.transport.playing,
        });
        self.process_guarded(inputs, outputs, frames);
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

    /// Why the engine plays silence, if a processor has panicked: see
    /// [`Fault`]. The same answer as [`super::EngineHandle::fault`].
    pub fn fault(&self) -> Option<Fault> {
        self.fault.get()
    }

    /// Start a block of `n` frames at `offset`: the block info and the
    /// device inputs into the graph. False if nothing runs (no schedule,
    /// or a standing fault): [`Self::finish_block`] then plays silence.
    pub(super) fn begin_block(
        &mut self,
        inputs: &[&[f32]],
        offset: usize,
        n: usize,
        degrade: Level,
    ) -> bool {
        let Some(s) = self.current.as_deref().filter(|_| !self.fault.raised()) else {
            return false;
        };
        // SAFETY: between blocks only worker 0 touches the block info,
        // input buffers and slots; workers see them after the root push.
        unsafe {
            *s.block.ptr() = crate::schedule::BlockInfo {
                frames: n,
                transport: self.transport,
                degrade,
            };
            let mut finite = true;
            for (k, &b) in s.input_bufs.iter().enumerate() {
                let dst = s.arena.write(b, n);
                match inputs.get(k).and_then(|x| x.get(offset..offset + n)) {
                    Some(src) => dst.copy_from_slice(src),
                    None => dst.fill(0.0),
                }
                let peak = simd::peak(dst);
                if peak.is_finite() {
                    s.arena.set_silent(b, peak == 0.0);
                } else {
                    // A NaN or an infinity from the device enters as zeros.
                    s.arena.clear(b, n);
                    finite = false;
                }
            }
            if !finite {
                self.stats.record_non_finite_input();
            }
        }
        true
    }

    /// Run the begun block to the end on this thread and the pool.
    pub(super) fn run_block(&mut self) {
        let Some(s) = self.current.as_deref() else {
            return;
        };
        match &self.pool {
            None => run_serial(s, &mut self.scratch, &self.fault),
            Some(p) => run_parallel(s, &p.shared, &mut self.scratch),
        }
    }

    /// Copy a finished block's `n` frames to `outputs` at `offset` and
    /// move the transport past it.
    pub(super) fn finish_block(&mut self, outputs: &mut [&mut [f32]], offset: usize, n: usize) {
        self.copy_out(outputs, offset, 0, n, n);
        self.advance(n);
    }

    /// Frames `from..from + len` of the finished `block`-frame block's
    /// outputs to `outputs[..][offset..offset + len]`. Silence without a
    /// schedule, or if a processor panicked: what the buffers hold is not
    /// to be played.
    pub(super) fn copy_out(
        &self,
        outputs: &mut [&mut [f32]],
        offset: usize,
        from: usize,
        len: usize,
        block: usize,
    ) {
        let s = self.current.as_deref().filter(|_| !self.fault.raised());
        for (k, out) in outputs.iter_mut().enumerate() {
            let Some(out) = out.get_mut(offset..offset + len) else {
                continue;
            };
            match s.and_then(|s| Some((s, *s.output_bufs.get(k)?))) {
                Some((s, b)) => {
                    // SAFETY: every cluster finished (Acquire on `remaining`).
                    let buf = unsafe { s.arena.read(b, block) };
                    out.copy_from_slice(&buf[from..from + len]);
                }
                None => out.fill(0.0),
            }
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.settle_flight();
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
