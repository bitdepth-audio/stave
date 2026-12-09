//! What a render thread's start hook achieved, the same type on every
//! backend.

use crate::error::Result;

/// The outcome of [`Stream::worker_setup`](crate::Stream::worker_setup)'s
/// hook on one thread, read there with
/// [`current_worker_status`](crate::current_worker_status).
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerStatus {
    /// The index the hook was called with (the engine's worker number).
    /// Windows and Linux also report the stream's own callback threads,
    /// as index 0.
    pub index: usize,
    /// Whether the thread got the platform's realtime scheduling: the
    /// Mach time-constraint policy on macOS, MMCSS "Pro Audio" on
    /// Windows, `SCHED_FIFO` on Linux.
    pub policy: Result<()>,
    /// Whether the thread joined the device's IO workgroup (macOS).
    /// Always [`Error::Unsupported`](crate::Error::Unsupported) elsewhere.
    pub join: Result<()>,
}
