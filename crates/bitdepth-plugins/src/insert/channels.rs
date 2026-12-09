//! Matching a track's channel count to a plugin's: a mono plugin on a
//! stereo track hears the channels averaged and feeds both; a stereo
//! plugin on a mono track hears the one channel on both inputs and is
//! averaged back down.

use std::mem::MaybeUninit;

/// Most channels a plugin bus may have here.
pub const MAX_CHANNELS: usize = 32;

/// The plugin's own input and output buffers, sized at open, that the
/// track's channels are folded into and out of.
pub struct Channels {
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    discrete_outputs: bool,
}

impl Channels {
    /// Buffers for a plugin with `inputs` and `outputs` channels and
    /// blocks of up to `max_block` frames.
    pub fn new(inputs: usize, outputs: usize, max_block: usize, discrete_outputs: bool) -> Self {
        Self {
            ins: vec![vec![0.0; max_block]; inputs],
            outs: vec![vec![0.0; max_block]; outputs],
            discrete_outputs,
        }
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
        plugin_outs: usize,
        run: impl FnOnce(&[&[f32]], &mut [&mut [f32]]),
    ) {
        let n = end - start;
        let plugin_ins = self.ins.len();
        let discrete = self.discrete_outputs && plugin_outs > 2;
        if discrete && plugin_ins == 0 && plugin_outs <= MAX_CHANNELS && out.len() == plugin_outs {
            // The normal multi-output instrument writes directly into the
            // graph's distinct channel buffers. No mixing or scratch copies.
            let mut direct: [MaybeUninit<&mut [f32]>; MAX_CHANNELS] =
                [const { MaybeUninit::uninit() }; MAX_CHANNELS];
            for (c, channel) in out.iter_mut().take(plugin_outs).enumerate() {
                let dst = &mut channel[start..end];
                dst.fill(0.0);
                direct[c].write(dst);
            }
            // SAFETY: `0..plugin_outs` were all initialized above and `plugin_outs <= MAX_CHANNELS`.
            let outs = unsafe {
                std::slice::from_raw_parts_mut(
                    direct.as_mut_ptr().cast::<&mut [f32]>(),
                    plugin_outs,
                )
            };
            run(&[], outs);
            return;
        }
        // Zero-copy fast path: channel counts match directly (stereo effect on
        // stereo track, stereo instrument on stereo track, mono on mono).
        if !discrete
            && plugin_ins <= MAX_CHANNELS
            && plugin_outs <= MAX_CHANNELS
            && (plugin_ins == 0 || plugin_ins == track.len())
            && plugin_outs == out.len()
        {
            let mut in_refs: [MaybeUninit<&[f32]>; MAX_CHANNELS] =
                [const { MaybeUninit::uninit() }; MAX_CHANNELS];
            for c in 0..plugin_ins {
                in_refs[c].write(&track[c][start..end]);
            }
            let mut out_refs: [MaybeUninit<&mut [f32]>; MAX_CHANNELS] =
                [const { MaybeUninit::uninit() }; MAX_CHANNELS];
            for (c, channel) in out.iter_mut().take(plugin_outs).enumerate() {
                out_refs[c].write(&mut channel[start..end]);
            }
            // SAFETY: indices `0..plugin_ins` and `0..plugin_outs` were all initialized above,
            // and `plugin_ins == track.len()` (when non-zero) and `plugin_outs == out.len()`.
            let ins = unsafe {
                std::slice::from_raw_parts(in_refs.as_ptr().cast::<&[f32]>(), plugin_ins)
            };
            // SAFETY: as for `ins`: `0..plugin_outs` were written above.
            let outs = unsafe {
                std::slice::from_raw_parts_mut(
                    out_refs.as_mut_ptr().cast::<&mut [f32]>(),
                    plugin_outs,
                )
            };
            run(ins, outs);
            return;
        }
        let active_outs = &mut self.outs[..plugin_outs];
        for (c, buf) in self.ins.iter_mut().enumerate() {
            fold(&mut buf[..n], c, plugin_ins, track.len(), |j| {
                &track[j][start..end]
            });
        }
        let mut in_refs: [MaybeUninit<&[f32]>; MAX_CHANNELS] =
            [const { MaybeUninit::uninit() }; MAX_CHANNELS];
        for (r, b) in in_refs.iter_mut().zip(&self.ins) {
            r.write(&b[..n]);
        }
        if discrete {
            for channel in active_outs.iter_mut() {
                channel[..n].fill(0.0);
            }
        }
        let mut out_refs: [MaybeUninit<&mut [f32]>; MAX_CHANNELS] =
            [const { MaybeUninit::uninit() }; MAX_CHANNELS];
        for (r, b) in out_refs.iter_mut().zip(active_outs.iter_mut()) {
            r.write(&mut b[..n]);
        }
        let ins_len = plugin_ins.min(MAX_CHANNELS);
        let outs_len = plugin_outs.min(MAX_CHANNELS);
        // SAFETY: the zip above wrote `0..ins_len`: `self.ins` holds `plugin_ins` buffers.
        let ins = unsafe { std::slice::from_raw_parts(in_refs.as_ptr().cast::<&[f32]>(), ins_len) };
        // SAFETY: the zip above wrote `0..outs_len`: `active_outs` holds `plugin_outs` buffers.
        let outs = unsafe {
            std::slice::from_raw_parts_mut(out_refs.as_mut_ptr().cast::<&mut [f32]>(), outs_len)
        };
        run(ins, outs);
        if discrete {
            // Never mix an unconnected drum bus into the main pair.
            for (c, dst) in out.iter_mut().enumerate() {
                if let Some(channel) = active_outs.get(c) {
                    dst[start..end].copy_from_slice(&channel[..n]);
                } else {
                    dst[start..end].fill(0.0);
                }
            }
            return;
        }
        let track_outs = out.len();
        for (c, dst) in out.iter_mut().enumerate() {
            fold(&mut dst[start..end], c, track_outs, plugin_outs, |j| {
                &active_outs[j][..n]
            });
        }
    }
}

/// Channel `c` of `count` from `sources` channels: the source channel
/// `c % sources` when there are no more sources than channels, else the
/// average of every source `j` with `j % count == c`. Silence without
/// sources.
fn fold<'a>(
    dst: &mut [f32],
    c: usize,
    count: usize,
    sources: usize,
    src: impl Fn(usize) -> &'a [f32],
) {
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
    fn six_stereo_pairs_stay_discrete_even_if_only_main_is_connected() {
        let mut ch = Channels::new(0, 12, 4, true);
        let mut data = [[0.0; 4]; 12];
        let mut outputs: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[..]).collect();
        ch.run(&[], &mut outputs, 0, 4, 12, mark);
        for (c, out) in outputs.iter().enumerate() {
            assert_eq!(**out, [c as f32; 4]);
        }
        ch.run(&[], &mut outputs[..2], 0, 4, 12, mark);
        assert_eq!(*outputs[0], [0.0; 4]);
        assert_eq!(*outputs[1], [1.0; 4]);
        ch.run(&[], &mut outputs, 0, 4, 12, |_, _| {});
        assert!(outputs.iter().all(|out| **out == [0.0; 4]));
    }

    #[test]
    fn mono_plugin_on_a_stereo_track() {
        let mut ch = Channels::new(1, 1, 8, false);
        let (l, r) = ([1.0f32; 8], [3.0f32; 8]);
        let (mut a, mut b) = ([0.0f32; 8], [0.0f32; 8]);
        ch.run(&[&l, &r], &mut [&mut a, &mut b], 2, 6, 1, mark);
        assert_eq!(a, [0.0, 0.0, 2.0, 2.0, 2.0, 2.0, 0.0, 0.0]);
        assert_eq!(b, a);
    }

    #[test]
    fn stereo_plugin_on_a_mono_track() {
        let mut ch = Channels::new(2, 2, 4, false);
        let x = [1.0f32; 4];
        let mut y = [0.0f32; 4];
        ch.run(&[&x], &mut [&mut y], 0, 4, 2, mark);
        // Outputs 1.0 and 2.0, averaged.
        assert_eq!(y, [1.5; 4]);
    }
}
