//! Clip player: plays preloaded audio at a timeline position.

use std::sync::Arc;

use crate::{ProcessContext, Processor};

/// Plays `data` (one `Vec` per channel) so that sample 0 sounds at
/// timeline sample `start`, following the transport. Silent while stopped
/// and outside the clip. Output channel `c` plays `data[c]`; extra
/// outputs are zeroed.
pub struct ClipPlayer {
    data: Arc<[Vec<f32>]>,
    start: u64,
}

impl ClipPlayer {
    /// A player for `data` starting at timeline sample `start`.
    pub fn new(data: Arc<[Vec<f32>]>, start: u64) -> Self {
        Self { data, start }
    }
}

impl Processor for ClipPlayer {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        let pos = cx.transport.position;
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let out = &mut out[..frames];
            out.fill(0.0);
            let Some(src) = self.data.get(c) else {
                continue;
            };
            if !cx.transport.playing {
                continue;
            }
            // Overlap of [pos, pos+frames) with [start, start+len).
            let clip_end = self.start + src.len() as u64;
            let lo = pos.max(self.start);
            let hi = (pos + frames as u64).min(clip_end);
            if lo >= hi {
                continue;
            }
            let (o, s, n) = (
                (lo - pos) as usize,
                (lo - self.start) as usize,
                (hi - lo) as usize,
            );
            out[o..o + n].copy_from_slice(&src[s..s + n]);
        }
    }
}
