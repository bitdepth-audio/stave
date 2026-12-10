//! Engine configuration.

use crate::{CompileEnv, ThreadHooks};

/// How blocks are executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecMode {
    /// Every cluster in order on the device callback thread.
    Serial,
    /// Dependency-counted clusters on `workers` threads in total, the
    /// callback thread included (so `workers - 1` are spawned). An idle
    /// worker parks until the thread that publishes work wakes it.
    Parallel { workers: usize },
    /// As [`ExecMode::Parallel`], and on the callback thread alone where
    /// that is measured to keep the worst block well under the pool's
    /// worst: waking the pool costs more than a light block does. Over
    /// at least the last [`ExecMode::AUTO_WINDOW`] seconds of audio on
    /// the pool, the work of the worst block (every thread's, added up)
    /// must be under 0.72 of the pool's worst block and under 0.4 of the
    /// period; alone, one block above 0.9 of the pool's worst or half
    /// the period brings the workers back. A graph change or a transport
    /// command starts with the workers
    /// ([`AudioEngine::alone`](crate::AudioEngine::alone)). The output is
    /// the same bits in every mode.
    Auto { workers: usize },
}

impl ExecMode {
    /// Seconds of audio an [`ExecMode::Auto`] engine plays on its pool
    /// before it may leave the workers asleep: the window its worst
    /// block is taken over.
    pub const AUTO_WINDOW: f64 = super::pace::WINDOW;
}

/// Everything fixed for an engine's lifetime.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub sample_rate: f64,
    /// Largest block the device will request; larger calls are chunked.
    pub max_block: usize,
    /// Largest channel count of any node.
    pub max_channels: usize,
    pub exec: ExecMode,
    pub hooks: ThreadHooks,
    /// UI → audio command ring capacity.
    pub command_capacity: usize,
    /// Audio → collector retirement ring capacity.
    pub retire_capacity: usize,
    /// Events each node can receive per block (extra are dropped).
    pub events_per_node: usize,
}

impl EngineConfig {
    /// Serial engine at `sample_rate` with blocks up to `max_block`, and
    /// default limits (64 channels, 4096 commands, 256 events per node).
    pub fn new(sample_rate: f64, max_block: usize) -> Self {
        Self {
            sample_rate,
            max_block: max_block.max(1),
            max_channels: 64,
            exec: ExecMode::Serial,
            hooks: ThreadHooks::default(),
            command_capacity: 4096,
            retire_capacity: 64,
            events_per_node: 256,
        }
    }

    /// The same configuration with `exec`.
    pub fn with_exec(mut self, exec: ExecMode) -> Self {
        self.exec = exec;
        self
    }

    /// What the compiler needs from this configuration.
    pub fn compile_env(&self) -> CompileEnv {
        CompileEnv {
            sample_rate: self.sample_rate,
            max_block: self.max_block,
            max_channels: self.max_channels,
            events_per_node: self.events_per_node,
        }
    }
}
