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
    /// As [`ExecMode::Parallel`] while blocks need the workers, and on
    /// the callback thread alone while they are light: waking the pool
    /// costs more than a light block does. The workers are left asleep
    /// once the time all threads spend on a block adds up to two thirds
    /// of the period or less (one thread then has it done in that); a
    /// graph change, a transport command or a block that takes more than
    /// half the period alone brings them back
    /// ([`AudioEngine::alone`](crate::AudioEngine::alone)). The output is
    /// the same bits in every mode.
    Auto { workers: usize },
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
