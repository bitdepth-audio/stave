//! Bitdepth real-time audio engine.
//!
//! The engine is split the way the low-latency report recommends:
//!
//! - **Model**: [`GraphDesc`] — nodes with stable [`NodeId`]s, channel
//!   counts, a live flag and a [`Processor`], plus edges.
//! - **Compiler**: [`compile`] — runs off the audio thread and turns a
//!   description into an immutable [`Schedule`]: topological order, track
//!   clusters split at live/ahead boundaries, buffer assignment with
//!   reuse, inserted sums and PDC delays.
//! - **Executor**: [`AudioEngine::process`], called from the device
//!   callback. It adopts new schedules with one swap at a block boundary
//!   and runs clusters serially or on a dependency-counted worker pool.
//!
//! [`Engine::new`] returns the two halves: an [`EngineHandle`] for the UI
//! side and an [`AudioEngine`] for the device side. They talk over
//! preallocated SPSC rings; retired schedules are freed on a collector
//! thread, so the audio path never allocates, frees or locks.
//!
//! [`degrade`] keeps the device path musical under CPU overload: a
//! deadline governor, processors told to shed work, and a smear of the
//! last good audio over a block that is not ready in time.
//!
//! [`automation`] carries per-parameter automation lanes from the UI to
//! processors, evaluated per sample against the [`Transport`].
//!
//! With the `coreaudio` feature (default), [`AudioEngine`] implements
//! `bitdepth_coreaudio::DriverEngine`, so a `bitdepth_coreaudio::Driver`
//! runs it on the device and carries it across device switches, losses
//! and rate changes.

pub mod automation;
pub mod clock;
#[cfg(feature = "coreaudio")]
mod coreaudio;
pub mod degrade;
pub mod engine;
pub mod event;
pub mod exec;
pub mod ftz;
pub mod graph;
pub mod processor;
pub mod processors;
pub mod ring;
pub mod schedule;
pub mod simd;
pub mod stats;
pub mod task_pool;
pub mod transport;
pub mod triple;

/// The block size renders run at, frames. Engines and plug-ins are
/// prepared for at least this, whatever the device's buffer, so an offline
/// render (which calls `process` with large chunks) runs few large blocks
/// instead of many device-sized ones, without re-preparing anything.
/// Measured on a 61-track session: renders stop getting faster above 512.
pub const RENDER_BLOCK: usize = 1024;
pub use engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, ExecMode, Fault, SubmitError, TransportCommand,
};
pub use event::{Event, EventKind};
pub use exec::ThreadHooks;
pub use graph::{
    compile, CompileEnv, CompileError, CompileReport, Compiled, Edge, GraphDesc, Layout, NodeDesc,
    NodeId,
};
pub use processor::{ProcessContext, Processor};
pub use processors::{
    repair_take, Delay, DiskWriter, Gain, MeterTap, RecordStats, RecordTap, SpaceGuard, TakeEnd,
    TakeFile, TakeOpen, TakeOptions, TakeSink, TakeStop,
};
pub use schedule::Schedule;
pub use stats::{PeakMeter, UtilHistogram, UtilStats};
pub use task_pool::{InlinePool, TaskPool};
pub use transport::Transport;
