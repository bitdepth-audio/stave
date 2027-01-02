//! A track's clips as one engine node: each region plays its stretch of a
//! file at its place in the song, sample-exact, with linear fades. Output
//! is stereo (mono files play on both sides). Regions never overlap; the
//! studio keeps them that way. Files stream from disk: the playlist's
//! [`Feed`] tells the streamer where it is, and a block reads only chunks
//! already loaded (see [`crate::media::stream`]).

use std::sync::Arc;

use bitdepth_engine::{ProcessContext, Processor};

use crate::media::stream::Feed;
use crate::media::Audio;

/// One clip in samples: plays `audio` from `offset` for `len` frames
/// starting at song frame `start`.
#[derive(Clone)]
pub struct Region {
    pub audio: Arc<Audio>,
    pub start: u64,
    pub offset: u64,
    pub len: u64,
    pub fade_in: u64,
    pub fade_out: u64,
    /// Constant clip gain, converted to linear by the graph builder.
    pub gain: f32,
}

impl Region {
    fn end(&self) -> u64 {
        self.start + self.len
    }

    /// Fade gain `k` frames into the region.
    fn fade(&self, k: u64) -> f32 {
        let mut g = 1.0;
        if k < self.fade_in {
            g = k as f32 / self.fade_in as f32;
        }
        let left = self.len - k;
        if left < self.fade_out {
            g = g.min(left as f32 / self.fade_out as f32);
        }
        g
    }
}

pub struct Playlist {
    regions: Vec<Region>,
    feed: Arc<Feed>,
}

impl Playlist {
    /// `regions` in any order.
    pub fn new(mut regions: Vec<Region>) -> Self {
        regions.sort_by_key(|r| r.start);
        let feed = Feed::new(
            regions
                .iter()
                .map(|r| (r.audio.clone(), r.start, r.offset, r.len))
                .collect(),
        );
        Playlist { regions, feed }
    }
}

impl Processor for Playlist {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        let t = cx.transport;
        // Stopped, the streamer still keeps the start position loaded.
        self.feed.enter(t.position, t.loop_region.map(|l| l.0));
        if !t.playing {
            for out in cx.outputs.iter_mut() {
                out[..n].fill(0.0);
            }
            self.feed.leave();
            return;
        }
        let (pos, end) = (t.position, t.position + n as u64);
        let first = self.regions.partition_point(|r| r.end() <= pos);
        // Fast path: a single region covers the whole block outside both fades.
        if let Some(r) = self.regions.get(first) {
            if r.start <= pos && r.end() >= end {
                let k0 = pos - r.start;
                let no_fade =
                    r.gain == 1.0 && k0 >= r.fade_in && (r.len - k0 - n as u64) >= r.fade_out;
                let channels = r.audio.channels();
                if no_fade && channels > 0 {
                    for (c, out) in cx.outputs.iter_mut().enumerate() {
                        r.audio
                            .copy_unity_into(c % channels, r.offset + k0, &mut out[..n]);
                    }
                    self.feed.leave();
                    return;
                }
            }
        }
        for out in cx.outputs.iter_mut() {
            out[..n].fill(0.0);
        }
        for r in self.regions[first..].iter().take_while(|r| r.start < end) {
            let (a, b) = (r.start.max(pos), r.end().min(end));
            let channels = r.audio.channels();
            for (c, out) in cx.outputs.iter_mut().enumerate() {
                if channels == 0 {
                    continue;
                }
                let k0 = a - r.start;
                let out = &mut out[(a - pos) as usize..(b - pos) as usize];
                r.audio.mix_into(c % channels, r.offset + k0, out, |i| {
                    r.fade(k0 + i as u64) * r.gain
                });
            }
        }
        self.feed.leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_engine::{InlinePool, Transport};

    fn run(p: &mut Playlist, pos: u64, n: usize) -> Vec<f32> {
        let (mut l, mut r) = (vec![9.0; n], vec![9.0; n]);
        let ins: [&[f32]; 0] = [];
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        let mut cx = ProcessContext {
            inputs: &ins,
            outputs: &mut outs,
            frames: n,
            events: &[],
            transport: Transport {
                playing: true,
                position: pos,
                tempo: 120.0,
                loop_region: None,
            },
            harmony: None,
            pool: &InlinePool,
        };
        p.process(&mut cx);
        l
    }

    #[test]
    fn regions_play_their_stretch_at_their_place() {
        let audio = Audio::resident(vec![(0..100).map(|i| i as f32).collect::<Vec<_>>()]);
        let mut p = Playlist::new(vec![Region {
            audio,
            start: 10,
            offset: 20,
            len: 5,
            fade_in: 0,
            fade_out: 0,
            gain: 1.0,
        }]);
        let out = run(&mut p, 8, 10);
        assert_eq!(
            out,
            vec![0.0, 0.0, 20.0, 21.0, 22.0, 23.0, 24.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn fades_ramp_in_and_out() {
        let audio = Audio::resident(vec![vec![1.0; 10]]);
        let mut p = Playlist::new(vec![Region {
            audio,
            start: 0,
            offset: 0,
            len: 10,
            fade_in: 4,
            fade_out: 2,
            gain: 1.0,
        }]);
        let out = run(&mut p, 0, 10);
        assert_eq!(
            out,
            vec![0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5]
        );
    }

    #[test]
    fn clip_gain_is_applied_without_allocating_on_the_audio_thread() {
        let audio = Audio::resident(vec![vec![1.0; 8]]);
        let mut p = Playlist::new(vec![Region {
            audio,
            start: 0,
            offset: 0,
            len: 8,
            fade_in: 0,
            fade_out: 0,
            gain: 0.5,
        }]);
        assert_eq!(run(&mut p, 0, 4), vec![0.5; 4]);
    }
}
