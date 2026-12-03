//! Giving the calling thread a Mach time-constraint (realtime) policy.

use super::ffi::system::*;
use super::host_time::timebase;
use crate::error::{Error, Result};
use crate::time_constraint::TimeConstraint;

/// [`TimeConstraint::default`] (Ardour's 0.90 / 0.95) for this period.
pub fn set_realtime_policy(period_frames: u32, sample_rate: f64) -> Result<()> {
    set_time_constraint(TimeConstraint::default(), period_frames, sample_rate)
}

/// Applies `tc` to the calling thread.
pub fn set_time_constraint(tc: TimeConstraint, period_frames: u32, sample_rate: f64) -> Result<()> {
    let p = tc
        .mach_values(period_frames, sample_rate, timebase())
        .map_err(Error::InvalidPolicy)?;
    let mut policy = thread_time_constraint_policy {
        period: p.period,
        computation: p.computation,
        constraint: p.constraint,
        preemptible: p.preemptible as i32,
    };
    // SAFETY: pthread_mach_thread_np returns the calling thread's port
    // without taking a reference; `policy` is COUNT integer_t's long.
    let kern = unsafe {
        thread_policy_set(
            pthread_mach_thread_np(pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY,
            (&mut policy as *mut thread_time_constraint_policy).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    };
    if kern == 0 {
        Ok(())
    } else {
        Err(Error::ThreadPolicy { kern })
    }
}
