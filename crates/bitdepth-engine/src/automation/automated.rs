//! `Automated`: what a processor holds to read one automated parameter.

use super::LaneReader;
use crate::Transport;

/// A lane reader plus a per-block buffer, sized in `prepare`, that a
/// processor renders its parameter's automation into each block.
pub struct Automated {
    lane: LaneReader,
    values: Vec<f32>,
}

impl Automated {
    /// Automation from `lane`; call [`Automated::prepare`] before `block`.
    pub fn new(lane: LaneReader) -> Self {
        Self {
            lane,
            values: Vec::new(),
        }
    }

    /// Allocate the buffer for blocks of up to `max_block` frames. Call
    /// from `Processor::prepare` (off the audio thread).
    pub fn prepare(&mut self, max_block: usize) {
        self.values = vec![0.0; max_block];
    }

    /// The normalized automated value at each of the block's `frames`
    /// frames, or `None` when the transport is stopped or the lane is
    /// inactive or empty; then the processor uses its manual value and
    /// events. `frames` must not exceed the `max_block` given to
    /// `prepare`. Never allocates.
    pub fn block(
        &mut self,
        transport: &Transport,
        sample_rate: f64,
        frames: usize,
    ) -> Option<&[f32]> {
        if !transport.playing {
            return None;
        }
        let out = &mut self.values[..frames];
        self.lane
            .render(
                transport.beat(sample_rate),
                transport.beats_per_frame(sample_rate),
                out,
            )
            .then_some(&*out)
    }

    /// As [`Automated::block`], except that while the transport is stopped
    /// an active lane holds its value at the playhead over the block (a
    /// fader sits where its automation puts it).
    pub fn block_or_held(
        &mut self,
        transport: &Transport,
        sample_rate: f64,
        frames: usize,
    ) -> Option<&[f32]> {
        if transport.playing {
            return self.block(transport, sample_rate, frames);
        }
        let held = self.lane.value_at(transport.beat(sample_rate))?;
        let out = &mut self.values[..frames];
        out.fill(held);
        Some(out)
    }
}
