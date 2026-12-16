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

#[cfg(test)]
mod tests {
    use super::Transport;

    #[test]
    fn until_wrap_never_straddles_loop_end() {
        for pos in 0..20u64 {
            for frames in 1..16usize {
                let t = Transport {
                    playing: true,
                    position: pos,
                    tempo: 120.0,
                    loop_region: Some((4, 12)),
                };
                let k = t.until_wrap(frames);
                assert!(k >= 1 && k <= frames);
                if pos < 12 {
                    assert!(pos + k as u64 <= 12);
                }
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Transport;

    #[kani::proof]
    fn transport_until_wrap_respects_loop_boundary() {
        let playing: bool = kani::any();
        let position: u64 = kani::any();
        let start: u64 = kani::any();
        let end: u64 = kani::any();
        let frames: usize = kani::any();
        kani::assume(frames > 0 && frames <= 4096 && start < end);
        let t = Transport {
            playing,
            position,
            tempo: 120.0,
            loop_region: Some((start, end)),
        };
        let k = t.until_wrap(frames);
        assert!(k >= 1 && k <= frames);
        if playing && position < end {
            assert!(position + k as u64 <= end);
        }
    }
}
