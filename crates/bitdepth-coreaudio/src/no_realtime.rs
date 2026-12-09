//! Off macOS there are no workgroups and no Mach time-constraint policy:
//! those items exist and do nothing. On a target with no audio host the
//! same goes for realtime priority; Windows and Linux have their own
//! (`host::realtime`).

use crate::error::{Error, Result};
use crate::time_constraint::TimeConstraint;

enum Never {}

pub fn set_realtime_policy(_period_frames: u32, _sample_rate: f64) -> Result<()> {
    Err(Error::Unsupported)
}

pub fn set_time_constraint(_tc: TimeConstraint, _period_frames: u32, _rate: f64) -> Result<()> {
    Err(Error::Unsupported)
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkerStatus {
    pub index: usize,
    pub policy: Result<()>,
    pub join: Result<()>,
}

pub fn current_worker_status() -> Option<WorkerStatus> {
    None
}

/// Uninhabited off macOS: there is nothing to join.
pub struct Workgroup(Never);

impl Workgroup {
    pub fn join(&self) -> Result<JoinToken> {
        match self.0 {}
    }

    pub fn max_parallel_threads(&self) -> usize {
        match self.0 {}
    }
}

/// Uninhabited off macOS.
pub struct JoinToken(Never);
