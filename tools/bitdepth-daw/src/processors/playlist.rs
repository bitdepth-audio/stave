//! A track's clips as one engine node: each region plays its stretch of a
//! file at its place in the song, sample-exact, with linear fades. Output
//! is stereo (mono files play on both sides). Regions never overlap; the
//! studio keeps them that way.

use std::sync::Arc;

use bitdepth_engine::{ProcessContext, Processor};

/// One clip in samples: plays `data` from `offset` for `len` frames
/// starting at song frame `start`.
#[derive(Clone)]
pub struct Region {
    pub data: Arc<[Vec<f32>]>,
    pub start: u64,
    pub offset: u64,
    pub len: u64,
    pub fade_in: u64,
    pub fade_out: u64,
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
}

impl Playlist {
    /// `regions` in any order.
    pub fn new(mut regions: Vec<Region>) -> Self {
        regions.sort_by_key(|r| r.start);
        Playlist { regions }
    }
}

impl Processor for Playlist {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        for out in cx.outputs.iter_mut() {
            out[..n].fill(0.0);
        }
        let t = cx.transport;
        if !t.playing {
            return;
        }
        let (pos, end) = (t.position, t.position + n as u64);
        let first = self.regions.partition_point(|r| r.end() <= pos);
        for r in self.regions[first..].iter().take_while(|r| r.start < end) {
            let (a, b) = (r.start.max(pos), r.end().min(end));
            for (c, out) in cx.outputs.iter_mut().enumerate() {
                let Some(src) = r.data.get(c % r.data.len().max(1)) else { continue };
                for song in a..b {
                    let k = song - r.start;
                    let i = (r.offset + k) as usize;
                    if let Some(x) = src.get(i) {
                        out[(song - pos) as usize] += x * r.fade(k);
                    }
                }
            }
        }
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
        let mut cx = ProcessContext { inputs: &ins, outputs: &mut outs, frames: n, events: &[], transport: Transport { playing: true, position: pos, tempo: 120.0, loop_region: None }, pool: &InlinePool };
        p.process(&mut cx);
        l
    }

    #[test]
    fn regions_play_their_stretch_at_their_place() {
        let data: Arc<[Vec<f32>]> = Arc::from(vec![(0..100).map(|i| i as f32).collect::<Vec<_>>()]);
        let mut p = Playlist::new(vec![Region { data, start: 10, offset: 20, len: 5, fade_in: 0, fade_out: 0 }]);
        let out = run(&mut p, 8, 10);
        assert_eq!(out, vec![0.0, 0.0, 20.0, 21.0, 22.0, 23.0, 24.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn fades_ramp_in_and_out() {
        let data: Arc<[Vec<f32>]> = Arc::from(vec![vec![1.0; 10]]);
        let mut p = Playlist::new(vec![Region { data, start: 0, offset: 0, len: 10, fade_in: 4, fade_out: 2 }]);
        let out = run(&mut p, 0, 10);
        assert_eq!(out, vec![0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5]);
    }
}
