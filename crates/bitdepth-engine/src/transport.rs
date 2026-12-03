//! Transport state as a processor sees it for one block.

/// Playback state at the first frame of the current block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transport {
    /// Whether the timeline is moving.
    pub playing: bool,
    /// Timeline position of the block's first frame, in samples.
    pub position: u64,
    /// Tempo in beats per minute.
    pub tempo: f64,
    /// Loop region `[start, end)` in samples, `start < end`, or `None`.
    /// Playback that reaches `end` from before it continues at `start`
    /// with no gap: the engine ends a block at `end`, so no block crosses
    /// it. A position at or past `end` plays on.
    pub loop_region: Option<(u64, u64)>,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            playing: false,
            position: 0,
            tempo: 120.0,
            loop_region: None,
        }
    }
}

impl Transport {
    /// Beats advanced per sample at `sample_rate` and the current tempo.
    pub fn beats_per_frame(&self, sample_rate: f64) -> f64 {
        self.tempo / (60.0 * sample_rate)
    }

    /// Timeline position of the block's first frame, in beats, at
    /// `sample_rate` and the current tempo (the tempo is constant).
    pub fn beat(&self, sample_rate: f64) -> f64 {
        self.position as f64 * self.beats_per_frame(sample_rate)
    }

    /// The length of a block of up to `frames` frames starting here that
    /// stops at the loop end: shorter than `frames` only while playing
    /// toward the end of a set loop. Never 0 for `frames > 0`.
    pub(crate) fn until_wrap(&self, frames: usize) -> usize {
        match self.loop_region {
            Some((_, end)) if self.playing && self.position < end => {
                usize::try_from(end - self.position).map_or(frames, |left| frames.min(left))
            }
            _ => frames,
        }
    }

    /// Move past a block of `frames` frames (a length from `until_wrap`)
    /// if playing, jumping to the loop start on reaching the loop end.
    /// True if it wrapped.
    pub(crate) fn advance(&mut self, frames: usize) -> bool {
        if !self.playing {
            return false;
        }
        self.position += frames as u64;
        match self.loop_region {
            Some((start, end)) if self.position == end => {
                self.position = start;
                true
            }
            _ => false,
        }
    }
}
