//! What a [`Driver`](super::Driver) runs.

use crate::io_context::IoContext;
use crate::Stream;

/// An audio engine a [`Driver`](super::Driver) moves from stream to
/// stream: it lives inside the running stream's IO callback, and comes
/// back to the driver between streams.
pub trait DriverEngine: Send + 'static {
    /// Off the audio thread, after `stream` started and before its first
    /// [`render`](Self::render): take on its sample rate and buffer size
    /// and move worker threads into its workgroup (see
    /// [`Stream::worker_setup`]). May allocate and block.
    fn attach(&mut self, stream: &Stream);

    /// On the IO thread: render one cycle. Must not allocate, lock or
    /// block.
    fn render(&mut self, io: &mut IoContext);
}
