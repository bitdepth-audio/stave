//! What a [`Driver`](super::Driver) is doing.

use crate::config::StreamConfig;
use crate::device_info::DeviceId;
use crate::error::Error;

/// A driver's state, for the app to show.
#[derive(Clone, Debug, PartialEq)]
pub enum DriverStatus {
    /// No stream: never opened, closed, or the last open failed.
    Stopped,
    /// Running with this configuration (`sample_rate` is the actual rate).
    Running(StreamConfig),
    /// `device` went away and nothing could take over: `error` says why
    /// the last attempt failed (for example no default output). The
    /// driver tries again whenever the device list or a default device
    /// changes.
    Lost { device: DeviceId, error: Error },
}
