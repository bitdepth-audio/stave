//! Matching a track's channel count to a plugin's: a mono plugin on a
//! stereo track hears the channels averaged and feeds both; a stereo
//! plugin on a mono track hears the one channel on both inputs and is
//! averaged back down.

/// Most channels a plugin bus may have here.
pub const MAX_CHANNELS: usize = 32;

/// The plugin's own input and output buffers, sized at open, that the
/// track's channels are folded into and out of.
pub struct Channels {
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
}

impl Channels {
    /// Buffers for a plugin with `inputs` and `outputs` channels and
    /// blocks of up to `max_block` frames.
    pub fn new(inputs: usize, outputs: usize, max_block: usize) -> Self {
        Self { ins: vec![vec![0.0; max_block]; inputs], outs: vec![vec![0.0; max_block]; outputs] }
    }

    /// Fold `track[..][start..end]` into the plugin's inputs, call `run`
    /// with the plugin's input and output slices, and fold its outputs
    /// into `out[..][start..end]`.
    pub fn run(
        &mut self,
        track: &[&[f32]],
        out: &mut [&mut [f32]],
        start: usize,
        end: usize,
        run: impl FnOnce(&[&[f32]], &mut [&mut [f32]]),
    ) {
        let n = end - start;
        let (plugin_ins, plugin_outs) = (self.ins.len(), self.outs.len());
        for (c, buf) in self.ins.iter_mut().enumerate() {
            fold(&mut buf[..n], c, plugin_ins, track.len(), |j| &track[j][start..end]);
        }
        let mut in_refs: [&[f32]; MAX_CHANNELS] = [&[]; MAX_CHANNELS];
        for (r, b) in in_refs.iter_mut().zip(&self.ins) {
            *r = &b[..n];
        }
        let mut bufs = self.outs.iter_mut();
        let mut out_refs: [&mut [f32]; MAX_CHANNELS] =
            std::array::from_fn(|_| bufs.next().map_or(&mut [][..], |b| &mut b[..n]));
        run(&in_refs[..plugin_ins], &mut out_refs[..plugin_outs]);
        let track_outs = out.len();
        for (c, dst) in out.iter_mut().enumerate() {
            fold(&mut dst[start..end], c, track_outs, plugin_outs, |j| &self.outs[j][..n]);
        }
    }
}

/// Channel `c` of `count` from `sources` channels: the source channel
/// `c % sources` when there are no more sources than channels, else the
/// average of every source `j` with `j % count == c`. Silence without
/// sources.
fn fold<'a>(dst: &mut [f32], c: usize, count: usize, sources: usize, src: impl Fn(usize) -> &'a [f32]) {
    if sources == 0 {
        dst.fill(0.0);
    } else if sources <= count {
        dst.copy_from_slice(src(c % sources));
    } else {
        let picked = (c..sources).step_by(count);
        let scale = 1.0 / picked.len() as f32;
        dst.fill(0.0);
        for j in picked {
            for (d, s) in dst.iter_mut().zip(src(j)) {
                *d += s * scale;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin that writes input channel `c % inputs` + `c` to output `c`.
    fn mark(ins: &[&[f32]], outs: &mut [&mut [f32]]) {
        for (c, o) in outs.iter_mut().enumerate() {
            for (i, x) in o.iter_mut().enumerate() {
                *x = ins.get(c % ins.len().max(1)).map_or(0.0, |s| s[i]) + c as f32;
            }
        }
    }

    #[test]
    fn mono_plugin_on_a_stereo_track() {
        let mut ch = Channels::new(1, 1, 8);
        let (l, r) = ([1.0f32; 8], [3.0f32; 8]);
        let (mut a, mut b) = ([0.0f32; 8], [0.0f32; 8]);
        ch.run(&[&l, &r], &mut [&mut a, &mut b], 2, 6, mark);
        assert_eq!(a, [0.0, 0.0, 2.0, 2.0, 2.0, 2.0, 0.0, 0.0]);
        assert_eq!(b, a);
    }

    #[test]
    fn stereo_plugin_on_a_mono_track() {
        let mut ch = Channels::new(2, 2, 4);
        let x = [1.0f32; 4];
        let mut y = [0.0f32; 4];
        ch.run(&[&x], &mut [&mut y], 0, 4, mark);
        // Outputs 1.0 and 2.0, averaged.
        assert_eq!(y, [1.5; 4]);
    }
}
