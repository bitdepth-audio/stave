//! The UI-side handle: compiles graphs and sends commands.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::command::{Command, TransportCommand};
use super::compile_env::SharedEnv;
use super::{Fault, FaultCell};
use crate::ring::Producer;
use crate::{
    compile, CompileEnv, CompileError, CompileReport, Event, GraphDesc, Layout, NodeId,
    UtilHistogram, UtilStats,
};

/// Why a graph was not submitted. The running schedule is unaffected.
#[derive(Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The graph did not compile.
    Compile(CompileError),
    /// The command ring is full; try again after a block or two.
    QueueFull,
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(e) => write!(f, "compile: {e}"),
            Self::QueueFull => f.write_str("engine command queue full"),
        }
    }
}

impl std::error::Error for SubmitError {}

/// The UI side of an engine. Owns the compiler state; sends schedules,
/// events and transport changes; reads stats and meters.
pub struct EngineHandle {
    compile_env: Arc<SharedEnv>,
    tx: Producer<Command>,
    layout: Layout,
    stats: Arc<UtilHistogram>,
    position: Arc<AtomicU64>,
    fault: Arc<FaultCell>,
    clock: Arc<crate::clock::Clock>,
    degrade: Arc<crate::degrade::DegradeShared>,
}

impl EngineHandle {
    pub(crate) fn new(
        tx: Producer<Command>,
        stats: Arc<UtilHistogram>,
        compile_env: Arc<SharedEnv>,
        position: Arc<AtomicU64>,
        fault: Arc<FaultCell>,
        clock: Arc<crate::clock::Clock>,
        degrade: Arc<crate::degrade::DegradeShared>,
    ) -> Self {
        Self {
            compile_env,
            tx,
            layout: Layout::default(),
            stats,
            position,
            fault,
            clock,
            degrade,
        }
    }

    /// How the device path is degrading under load, and why it has (see
    /// [`crate::degrade`]). Lock-free.
    pub fn degrade(&self) -> crate::degrade::DegradeStats {
        self.degrade.snapshot()
    }

    /// Allow or forbid smears (on by default). Forbid them while a take
    /// records: a smeared callback's input frames never reach the graph,
    /// so the take would lose them. Blocks are then waited for, late or
    /// not, as without degradation; processors are still told the level.
    pub fn set_smear_allowed(&self, on: bool) {
        self.degrade.set_allowed(on);
    }

    /// The song frame and host time of the audio side's latest device
    /// cycle (see [`crate::clock`]): where a timestamped controller
    /// message belongs. Published by
    /// [`AudioEngine::process_at`](crate::AudioEngine::process_at).
    pub fn clock(&self) -> Arc<crate::clock::Clock> {
        self.clock.clone()
    }

    /// Compile `desc` against the last submitted schedule and send it.
    /// The audio side swaps it in at its next block boundary, handing
    /// kept processors and delay lines across. Compiles at the engine's
    /// current rate and block size (see `AudioEngine::reconfigure`).
    pub fn submit(&mut self, desc: GraphDesc) -> Result<CompileReport, SubmitError> {
        let mut st = self.compile_env.lock();
        for (id, latency) in st.latency.drain() {
            self.layout.set_latency(id, latency);
        }
        let compiled = compile(desc, &self.layout, &st.current).map_err(SubmitError::Compile)?;
        match self.tx.push(Command::Schedule(compiled.schedule)) {
            Ok(()) => {
                self.layout = compiled.layout;
                Ok(compiled.report)
            }
            Err(_) => Err(SubmitError::QueueFull),
        }
    }

    /// What the next compile runs against: the engine's current sample
    /// rate and block size, and its fixed limits.
    pub fn compile_env(&self) -> CompileEnv {
        self.compile_env.lock().current
    }

    /// True when a reconfigure changed some kept processor's latency and
    /// no submit has run since; submit the graph again to recompute PDC.
    pub fn latency_changed(&self) -> bool {
        !self.compile_env.lock().latency.is_empty()
    }

    /// Queue `event` for node `node` in the next block. False if the ring is full.
    pub fn send_event(&mut self, node: NodeId, event: Event) -> bool {
        self.tx.push(Command::Event { node, event }).is_ok()
    }

    /// Queue a transport change. False if the ring is full.
    pub fn transport(&mut self, cmd: TransportCommand) -> bool {
        self.tx.push(Command::Transport(cmd)).is_ok()
    }

    /// The transport position, in samples, after the audio side's last
    /// callback: the next frame to play (loop wraps included). Lock-free.
    pub fn position(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }

    /// Why the engine plays silence, if a processor has panicked: see
    /// [`Fault`]. Submitting a graph without the faulted processor brings
    /// the sound back. Lock-free.
    pub fn fault(&self) -> Option<Fault> {
        self.fault.get()
    }

    /// Deadline-utilisation summary since the last reset.
    pub fn stats(&self) -> UtilStats {
        self.stats.snapshot()
    }

    /// Smoothed real-time DSP load (callback wall time / block period).
    pub fn dsp_load(&self) -> f64 {
        self.stats.current()
    }

    /// Clear the utilisation histogram.
    pub fn reset_stats(&self) {
        self.stats.reset()
    }

    /// The compiler's view of the last submitted schedule.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
}
