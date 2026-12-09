//! What to open.

use crate::device_info::DeviceId;

/// The devices, rate and buffer a [`Stream`](crate::Stream) runs at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamConfig {
    /// Capture device. `None` is output-only. A device different from
    /// `output` is joined to it with the output as the clock: through a
    /// private aggregate on macOS, through a ring between two streams
    /// (no drift correction) on Windows and Linux. Either way it must
    /// run at the output's rate.
    pub input: Option<DeviceId>,
    pub output: DeviceId,
    /// `None` keeps the output device's current nominal rate.
    pub sample_rate: Option<f64>,
    /// IO buffer in frames; must be inside the device's range. macOS:
    /// every cycle's size. Windows, Linux: the most the callback sees
    /// at once; the device's own block is what the host chooses.
    pub buffer_frames: u32,
}
