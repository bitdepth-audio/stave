//! What to open.

use crate::device_info::DeviceId;

/// The devices, rate and buffer a [`Stream`](crate::Stream) runs at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamConfig {
    /// Capture device. `None` is output-only. A device different from
    /// `output` is joined through a private aggregate (output = clock).
    pub input: Option<DeviceId>,
    pub output: DeviceId,
    /// `None` keeps the output device's current nominal rate.
    pub sample_rate: Option<f64>,
    /// IO buffer in frames; must be inside the device's range.
    pub buffer_frames: u32,
}
