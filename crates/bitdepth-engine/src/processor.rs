//! The real-time processor contract and the context it runs in.

use crate::{Event, TaskPool, Transport};

/// Everything a processor sees for one block.
pub struct ProcessContext<'a> {
    /// Input channels, each `frames` long.
    pub inputs: &'a [&'a [f32]],
    /// Output channels, each `frames` long. Never aliases an input.
    pub outputs: &'a mut [&'a mut [f32]],
    /// Frames in this block (at most the `max_block` given to `prepare`).
    pub frames: usize,
    /// Events for this block, sorted by frame, every `frame < frames`.
    pub events: &'a [Event],
    /// Transport at the block's first frame.
    pub transport: Transport,
    /// Pool for fanning work out; the calling worker participates.
    pub pool: &'a dyn TaskPool,
}

/// The real-time half of a plug-in or built-in node.
///
/// `prepare` runs off the audio thread before the processor is first
/// scheduled. `process` runs on whichever worker picks the node's cluster;
/// it must not allocate, lock or make syscalls.
pub trait Processor: Send {
    /// Allocate everything needed for blocks up to `max_block` frames.
    fn prepare(&mut self, sample_rate: f64, max_block: usize);

    /// Delay this processor adds to its signal, in samples.
    fn latency(&self) -> u32 {
        0
    }

    /// How many samples of output may follow silent input with no events.
    /// `None` means infinite: the node always runs (sources, generators).
    fn tail(&self) -> Option<u32>;

    /// Whether the node may sleep once its output has stayed silent for a
    /// while with silent input and no events, even though its tail is
    /// unknown or infinite (an instrument, a plug-in that reports an
    /// infinite tail): it then makes sound only from its input and events.
    /// Anything that sounds from the transport by itself (a clip player, a
    /// sequencer while playing) must answer false, the default. A sleeping
    /// node wakes on input, an event, or the transport starting, stopping
    /// or moving.
    fn may_sleep(&self, transport: &Transport) -> bool {
        let _ = transport;
        false
    }

    /// The engine is short of time (see [`crate::degrade`]): from the
    /// next `process` call on, run at `level`. Called on the audio
    /// thread, just before `process`, whenever the level differs from the
    /// one this processor was last told (and once before its first
    /// block). A processor with a cheaper mode (lower oversampling, a
    /// shorter analysis window, fewer voices) or non-audio work (a tap
    /// feeding a display) sheds it here, and must change over without a
    /// click; the rest ignore it (the default). Must not allocate, lock
    /// or block. Offline renders always run at [`Level::Normal`].
    ///
    /// [`Level::Normal`]: crate::degrade::Level::Normal
    fn degrade(&mut self, level: crate::degrade::Level) {
        let _ = level;
    }

    /// Render one block.
    fn process(&mut self, cx: &mut ProcessContext);
}
