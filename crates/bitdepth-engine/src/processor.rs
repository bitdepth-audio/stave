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

    /// Render one block.
    fn process(&mut self, cx: &mut ProcessContext);
}
