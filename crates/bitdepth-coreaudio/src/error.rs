//! The crate's error type. Every variant names what was asked for and
//! what the device said, so a failed open reads as a diagnosis.

use crate::device_info::DeviceId;
use crate::fourcc;
use std::fmt;

/// A crate-wide `Result`.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong opening or driving a device.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// This platform has no such thing (workgroups off macOS, any device
    /// on a target with no audio host).
    Unsupported,
    /// A call into the audio host (WASAPI, ALSA) failed; `message` is the
    /// host's own.
    Host { call: &'static str, message: String },
    /// A HAL / CoreFoundation call returned a non-zero `OSStatus`.
    Os { call: &'static str, status: i32 },
    /// A property returned a size other than the type it should hold.
    BadPropertySize {
        call: &'static str,
        expected: usize,
        got: usize,
    },
    /// No device with this id exists (unplugged, or never did).
    DeviceNotFound(DeviceId),
    /// No default device for this direction.
    NoDefaultDevice { input: bool },
    /// The device has no channels in the direction it was asked to serve.
    NoChannels { device: DeviceId, input: bool },
    /// The device does not list the requested rate.
    SampleRateUnsupported {
        device: DeviceId,
        requested: f64,
        available: Vec<(f64, f64)>,
    },
    /// The device accepted the rate change but never reported it.
    SampleRateNotApplied {
        device: DeviceId,
        requested: f64,
        actual: f64,
    },
    /// The requested buffer is outside the device's range.
    BufferSizeOutOfRange {
        device: DeviceId,
        requested: u32,
        min: u32,
        max: u32,
    },
    /// The device read back a different buffer size than was set.
    BufferSizeNotApplied {
        device: DeviceId,
        requested: u32,
        actual: u32,
    },
    /// A stream's IO format is not (and could not be made) 32-bit float PCM.
    UnsupportedFormat {
        device: DeviceId,
        input: bool,
        found: String,
    },
    /// The private aggregate never published the expected channel layout.
    AggregateNotReady {
        expected_in: u32,
        expected_out: u32,
        got_in: u32,
        got_out: u32,
    },
    /// The device has not run a cycle: not started, stalled, or (Windows,
    /// Linux) it died or delivered nothing while the stream opened.
    NotRunning,
    /// The device returned no IO-thread workgroup.
    NoWorkgroup,
    /// An `os_workgroup_*` call failed with this errno.
    Workgroup { call: &'static str, errno: i32 },
    /// A time-constraint policy whose numbers XNU would reject.
    InvalidPolicy(String),
    /// `thread_policy_set` returned this `kern_return_t`.
    ThreadPolicy { kern: i32 },
    /// The host refused the calling thread realtime priority: `call`
    /// failed with this system error (a Win32 error code, an errno).
    ThreadPriority { call: &'static str, code: i32 },
    /// The driver's engine is lent out (an offline render) until restored.
    EngineLent,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Error::*;
        let dir = |input: &bool| if *input { "input" } else { "output" };
        match self {
            Unsupported => write!(f, "not supported on this platform"),
            Host { call, message } => write!(f, "{call} failed: {message}"),
            Os { call, status } => {
                write!(f, "{call} failed: OSStatus {}", fourcc::describe(*status))
            }
            BadPropertySize {
                call,
                expected,
                got,
            } => {
                write!(f, "{call}: property is {got} bytes, expected {expected}")
            }
            DeviceNotFound(id) => write!(f, "audio device {} not found", id.0),
            NoDefaultDevice { input } => write!(f, "no default {} device", dir(input)),
            NoChannels { device, input } => {
                write!(f, "device {} has no {} channels", device.0, dir(input))
            }
            SampleRateUnsupported {
                device,
                requested,
                available,
            } => write!(
                f,
                "device {} does not support {requested} Hz (available: {available:?})",
                device.0
            ),
            SampleRateNotApplied {
                device,
                requested,
                actual,
            } => write!(
                f,
                "device {} stayed at {actual} Hz after asking for {requested} Hz",
                device.0
            ),
            BufferSizeOutOfRange {
                device,
                requested,
                min,
                max,
            } => write!(
                f,
                "device {} supports buffers of {min}..={max} frames, not {requested}",
                device.0
            ),
            BufferSizeNotApplied {
                device,
                requested,
                actual,
            } => write!(
                f,
                "device {} runs at {actual} frames after asking for {requested}",
                device.0
            ),
            UnsupportedFormat {
                device,
                input,
                found,
            } => write!(
                f,
                "device {} {} stream is {found}; need 32-bit float PCM",
                device.0,
                dir(input)
            ),
            AggregateNotReady {
                expected_in,
                expected_out,
                got_in,
                got_out,
            } => write!(
                f,
                "aggregate device reported {got_in} in / {got_out} out channels, \
                 expected {expected_in} / {expected_out}"
            ),
            NotRunning => write!(f, "device IO thread has not run its first cycle"),
            NoWorkgroup => write!(f, "device has no IO-thread workgroup"),
            Workgroup { call, errno } => write!(f, "{call} failed: errno {errno}"),
            InvalidPolicy(why) => write!(f, "invalid time-constraint policy: {why}"),
            ThreadPolicy { kern } => write!(f, "thread_policy_set failed: kern_return_t {kern}"),
            ThreadPriority { call, code } => write!(f, "{call} failed: error {code}"),
            EngineLent => write!(f, "the engine is lent out for an offline render"),
        }
    }
}

impl std::error::Error for Error {}
