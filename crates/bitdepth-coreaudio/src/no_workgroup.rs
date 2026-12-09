//! Off macOS there are no workgroups and no Mach time-constraint policy:
//! those items exist and do nothing.

use crate::error::{Error, Result};
use crate::time_constraint::TimeConstraint;

enum Never {}

pub fn set_time_constraint(_tc: TimeConstraint, _period_frames: u32, _rate: f64) -> Result<()> {
    Err(Error::Unsupported)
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
