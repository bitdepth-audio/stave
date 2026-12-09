//! Bitdepth's audio device layer: one API over the CoreAudio HAL
//! (macOS), WASAPI (Windows) and ALSA (Linux). The crate is named for
//! the first of them.
//!
//! On macOS it opens devices with an IOProc (not an AUHAL), so the
//! engine controls the buffer size, gets the IO thread's `os_workgroup`,
//! and can join its own realtime workers to it. Apple Silicon schedules
//! unjoined threads as unrelated to the audio deadline (WWDC20 10224);
//! cpal exposes none of this. See `reports/DAW audio engine low
//! latency.md`.
//!
//! - [`devices`]: enumerate the system's devices.
//! - [`Stream::open`]: run a callback on one device, or on two joined
//!   (macOS: a private aggregate; elsewhere a ring between two streams)
//!   when input and output are different devices.
//! - [`Stream::workgroup`], [`Workgroup::join`], [`set_realtime_policy`],
//!   [`Stream::worker_setup`]: realtime worker threads.
//! - [`DeviceWatcher`], [`Stream::poll_event`]: device-list, default-device,
//!   device-loss and rate-change notifications as [`DeviceEvent`]s.
//! - [`Driver`]: an engine handed from stream to stream across device
//!   switches, losses and rate changes.
//!
//! On Windows and Linux the same items run on WASAPI and ALSA through
//! cpal (`host`, which says what each means there): there are no
//! workgroups, and realtime is the host's priority for audio threads.
//! What differs for a caller: a [`DeviceInfo::uid`] is only a name
//! there, [`Stream::buffer_frames`] is the most the callback sees and
//! not every cycle's size, [`Stream::device`] is the output (not an
//! aggregate), and the stream's own callback threads report a
//! [`WorkerStatus`]. On any other target [`devices`] is empty and
//! [`Stream::open`] returns [`Error::Unsupported`].

// On a target with no audio host the whole API is there with nothing
// behind it (`stub`): what the backends share builds and is not called.
#![cfg_attr(
    not(any(target_os = "macos", windows, target_os = "linux")),
    allow(dead_code)
)]

// The HAL's buffer layouts are parsed and filled only on macOS; off it
// these two still build and run their tests.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod buffer_list;
mod config;
mod device_event;
mod device_info;
mod driver;
mod error;
pub mod fourcc;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod interleave;
mod io_context;
mod latency;
mod planar;
mod stream_state;
mod time_constraint;
mod worker_status;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

#[cfg(not(target_os = "macos"))]
mod no_workgroup;

#[cfg(any(windows, target_os = "linux"))]
mod host;
#[cfg(any(windows, target_os = "linux"))]
use host as platform;

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod stub;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
use stub as platform;

pub use config::StreamConfig;
pub use device_event::DeviceEvent;
pub use device_info::{BufferRange, DeviceId, DeviceInfo};
pub use driver::{Driver, DriverEngine, DriverStatus};
pub use error::{Error, Result};
pub use io_context::{Inputs, IoContext, Outputs, Timestamp};
pub use latency::{DirectionLatency, Latencies};
pub use platform::{
    current_worker_status, default_device, device_alive, devices, host_time_now,
    host_time_to_nanos, set_realtime_policy, set_time_constraint, DeviceWatcher, JoinToken, Stream,
    Workgroup,
};
pub use time_constraint::{MachPolicy, TimeConstraint};
pub use worker_status::WorkerStatus;
