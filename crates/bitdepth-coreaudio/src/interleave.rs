//! Moving samples between HAL buffers and [`Planar`] scratch.
//!
//! A HAL `AudioBufferList` is a sequence of buffers, each interleaved
//! with its own channel count (non-interleaved streams are buffers of one
//! channel). Channels are numbered globally across the list. A stream
//! serves a contiguous *window* of those global channels (on an aggregate,
//! the channels of one sub-device), starting at `window_first`.
//!
//! Both functions are allocation-free and clamp every length, so a
//! malformed buffer from the HAL degrades to silence, never a panic.

use crate::planar::Planar;

/// Copies the columns of one interleaved buffer that fall inside the
/// window into planar channels. `buffer_first` is the global index of the
/// buffer's first column.
pub(crate) fn deinterleave(
    src: &[f32],
    src_channels: usize,
    buffer_first: usize,
    frames: usize,
    dst: &mut Planar,
    window_first: usize,
) {
    if src_channels == 0 {
        return;
    }
    let frames = frames.min(src.len() / src_channels).min(dst.capacity());
    for col in 0..src_channels {
        let Some(ch) = (buffer_first + col).checked_sub(window_first) else {
            continue;
        };
        if ch >= dst.channels() {
            continue;
        }
        let out = dst.channel_mut(ch, frames);
        for (f, o) in out.iter_mut().enumerate() {
            *o = src[f * src_channels + col];
        }
    }
}

/// Writes planar channels into one interleaved buffer. Columns outside
/// the window (other sub-devices' outputs) are zeroed.
pub(crate) fn interleave(
    src: &Planar,
    window_first: usize,
    dst: &mut [f32],
    dst_channels: usize,
    buffer_first: usize,
    frames: usize,
) {
    if dst_channels == 0 {
        return;
    }
    let frames = frames.min(dst.len() / dst_channels);
    for col in 0..dst_channels {
        let ch = (buffer_first + col)
            .checked_sub(window_first)
            .filter(|&c| c < src.channels());
        match ch {
            Some(ch) => {
                let plane = src.channel(ch, frames);
                for f in 0..plane.len() {
                    dst[f * dst_channels + col] = plane[f];
                }
                for f in plane.len()..frames {
                    dst[f * dst_channels + col] = 0.0;
                }
            }
            None => {
                for f in 0..frames {
                    dst[f * dst_channels + col] = 0.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deinterleaves_stereo() {
        let src = [1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        let mut p = Planar::new(2, 8);
        deinterleave(&src, 2, 0, 3, &mut p, 0);
        assert_eq!(p.channel(0, 3), &[1.0, 2.0, 3.0]);
        assert_eq!(p.channel(1, 3), &[-1.0, -2.0, -3.0]);
    }

    #[test]
    fn window_selects_subdevice_channels() {
        // Two buffers: global channels 0-1 (another sub-device) and 2 (ours).
        let mut p = Planar::new(1, 4);
        deinterleave(&[9.0, 9.0, 9.0, 9.0], 2, 0, 2, &mut p, 2);
        assert_eq!(p.channel(0, 2), &[0.0, 0.0]);
        deinterleave(&[5.0, 6.0], 1, 2, 2, &mut p, 2);
        assert_eq!(p.channel(0, 2), &[5.0, 6.0]);
    }

    #[test]
    fn short_buffers_clamp() {
        let mut p = Planar::new(2, 2);
        // Claims 8 frames; buffer holds 1.5, planar holds 2.
        deinterleave(&[1.0, 2.0, 3.0], 2, 0, 8, &mut p, 0);
        assert_eq!(p.channel(0, 2), &[1.0, 0.0]);
    }

    #[test]
    fn interleave_round_trips_and_zeroes_foreign_columns() {
        let mut p = Planar::new(2, 4);
        p.channel_mut(0, 3).copy_from_slice(&[1.0, 2.0, 3.0]);
        p.channel_mut(1, 3).copy_from_slice(&[-1.0, -2.0, -3.0]);
        // A 3-channel buffer whose column 0 belongs to another device.
        let mut dst = [7.0; 9];
        interleave(&p, 1, &mut dst, 3, 0, 3);
        assert_eq!(dst, [0.0, 1.0, -1.0, 0.0, 2.0, -2.0, 0.0, 3.0, -3.0]);

        let mut back = Planar::new(2, 4);
        deinterleave(&dst, 3, 0, 3, &mut back, 1);
        assert_eq!(back.channel(0, 3), p.channel(0, 3));
        assert_eq!(back.channel(1, 3), p.channel(1, 3));
    }

    #[test]
    fn interleave_pads_past_capacity() {
        let p = Planar::new(1, 2);
        let mut dst = [7.0; 4];
        interleave(&p, 0, &mut dst, 1, 0, 4);
        assert_eq!(dst, [0.0; 4]);
    }
}
