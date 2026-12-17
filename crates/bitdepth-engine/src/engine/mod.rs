//! The engine's two halves and how they are created.

mod advance;
mod audio;
mod collector;
mod command;
mod compile_env;
mod config;
mod fault;
mod guard;
mod handle;
mod intake;
mod reconfigure;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

pub use audio::AudioEngine;
pub use command::TransportCommand;
pub use config::{EngineConfig, ExecMode};
pub use fault::Fault;
pub(crate) use fault::FaultCell;
pub use guard::{BUDGET, HELP};
pub use handle::{EngineHandle, SubmitError};

use crate::ring::ring;
use crate::UtilHistogram;
use compile_env::SharedEnv;

/// Creates engines.
pub struct Engine;

impl Engine {
    /// Build an engine: the UI-side handle and the device-side processor.
    ///
    /// Spawns the worker pool (parallel mode, running
    /// `cfg.hooks.on_worker_start` on each) and the collector thread.
    /// Nothing plays until a graph is submitted.
    #[allow(clippy::new_ret_no_self)] // the API is the pair of halves
    pub fn new(cfg: EngineConfig) -> (EngineHandle, AudioEngine) {
        let (cmd_tx, cmd_rx) = ring(cfg.command_capacity);
        let (retire_tx, retire_rx) = ring(cfg.retire_capacity);
        let stats = Arc::new(UtilHistogram::new());
        let shared = Arc::new(SharedEnv::new(cfg.compile_env()));
        let position = Arc::new(AtomicU64::new(0));
        let clock = Arc::new(crate::clock::Clock::default());
        let mut audio = AudioEngine::new(
            &cfg,
            cmd_rx,
            retire_tx,
            retire_rx,
            stats.clone(),
            shared.clone(),
            position.clone(),
        );
        audio.clock = clock.clone();
        let handle = EngineHandle::new(
            cmd_tx,
            stats,
            shared,
            position,
            audio.fault.clone(),
            clock,
            audio.degrade.clone(),
        );
        (handle, audio)
    }
}
