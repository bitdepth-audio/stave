//! The engine's transport as a hosted plugin sees it.

use bitdepth_engine::Transport;
use stave_host::realtime::TransportInfo;

/// Quarter notes per bar: the engine's transport has no meter yet, so
/// plugins are told 4/4.
const BEATS_PER_BAR: f64 = 4.0;

/// Where `t` is `offset` frames into its block, at `sample_rate`.
pub fn info(t: &Transport, sample_rate: f64, offset: usize) -> TransportInfo {
    let position = if t.playing {
        t.position + offset as u64
    } else {
        t.position
    };
    let beats = position as f64 * t.beats_per_frame(sample_rate);
    let bar = (beats / BEATS_PER_BAR).floor();
    TransportInfo {
        playing: t.playing,
        tempo_bpm: t.tempo,
        time_sig: (4, 4),
        position_frames: position as i64,
        position_beats: beats,
        bar_start_beats: bar * BEATS_PER_BAR,
        bar_number: bar as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_bars_from_the_offset_position() {
        let t = Transport {
            playing: true,
            position: 48_000 * 2,
            tempo: 120.0,
            loop_region: None,
        };
        // 2 s at 120 BPM is beat 4; 24_000 frames on is beat 5, bar 1.
        let i = info(&t, 48_000.0, 24_000);
        assert_eq!(
            (i.position_beats, i.bar_start_beats, i.bar_number),
            (5.0, 4.0, 1)
        );
        let stopped = Transport {
            playing: false,
            ..t
        };
        assert_eq!(info(&stopped, 48_000.0, 24_000).position_frames, 96_000);
    }
}
