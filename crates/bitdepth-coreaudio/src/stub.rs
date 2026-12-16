//! Targets with no audio host (wasm among them): the same API surface,
//! with nothing to open.

use crate::config::StreamConfig;
use crate::device_event::DeviceEvent;
use crate::device_info::{DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use crate::io_context::IoContext;
use crate::latency::Latencies;

pub use crate::no_workgroup::{set_time_constraint, JoinToken, Workgroup};
use crate::worker_status::WorkerStatus;

enum Never {}

/// With no host there is no realtime priority to ask for.
pub fn set_realtime_policy(_period_frames: u32, _sample_rate: f64) -> Result<()> {
    Err(Error::Unsupported)
}

/// No stream ever runs a worker hook here.
pub fn current_worker_status() -> Option<WorkerStatus> {
    None
}

/// No stream ever stamps a cycle here, and some of these targets have
/// no clock: always 0.
pub fn host_time_now() -> u64 {
    0
}

/// There is no system counter to convert: `ticks` as it is.
pub fn host_time_to_nanos(ticks: u64) -> u64 {
    ticks
}

pub fn devices() -> Result<Vec<DeviceInfo>> {
    Ok(Vec::new())
}

pub fn default_device(_input: bool) -> Result<DeviceId> {
    Err(Error::Unsupported)
}

pub fn device_alive(_id: DeviceId) -> bool {
    false
}

/// With no devices nothing ever changes.
pub struct DeviceWatcher;

impl DeviceWatcher {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    pub fn poll(&self) -> Option<DeviceEvent> {
        None
    }

    pub fn dropped(&self) -> u64 {
        0
    }
}

/// Uninhabited: [`Stream::open`] always fails.
pub struct Stream(Never);

impl Stream {
    pub fn open<F>(_config: StreamConfig, _callback: F) -> Result<Self>
    where
        F: FnMut(&mut IoContext) + Send + 'static,
    {
        Err(Error::Unsupported)
    }

    pub fn device(&self) -> DeviceId {
        match self.0 {}
    }

    pub fn is_aggregate(&self) -> bool {
        match self.0 {}
    }

    pub fn sample_rate(&self) -> f64 {
        match self.0 {}
    }

    pub fn buffer_frames(&self) -> u32 {
        match self.0 {}
    }

    pub fn input_channels(&self) -> usize {
        match self.0 {}
    }

    pub fn output_channels(&self) -> usize {
        match self.0 {}
    }

    pub fn latency(&self) -> Latencies {
        match self.0 {}
    }

    pub fn cycles(&self) -> u64 {
        match self.0 {}
    }

    pub fn overloads(&self) -> u64 {
        match self.0 {}
    }

    pub fn oversize_cycles(&self) -> u64 {
        match self.0 {}
    }

    pub fn panicked(&self) -> bool {
        match self.0 {}
    }

    pub fn is_alive(&self) -> bool {
        match self.0 {}
    }

    pub fn poll_event(&self) -> Option<DeviceEvent> {
        match self.0 {}
    }

    pub fn workgroup(&self) -> Result<Workgroup> {
        match self.0 {}
    }

    pub fn max_parallel_threads(&self) -> Result<usize> {
        match self.0 {}
    }

    pub fn worker_setup(&self) -> impl Fn(usize) + Send + Sync + 'static {
        match self.0 {}
        #[allow(unreachable_code)]
        |_| {}
    }
}
