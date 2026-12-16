//! Moving samples between HAL buffers and [`Planar`] scratch.
//!
//! A HAL `AudioBufferList` is a sequence of buffers, each interleaved
//! with its own channel count (non-interleaved streams are buffers of one
//! channel). Channels are numbered globally across the list. A stream
//! serves a contiguous *window* of those global channels (on an aggregate,
//! the channels of one sub-device), starting at `window_first`.
//!
//! Every function is allocation-free and clamps every length, so a
//! malformed buffer from the HAL (null data, a short byte size) degrades
//! to silence: never a panic, never last cycle's samples.

use crate::planar::Planar;

/// Fills the window's first `frames` from a list of interleaved buffers,
/// each given with its channel count. A window channel no buffer covers
/// is zeroed, as is every frame a buffer is too short to supply.
pub(crate) fn deinterleave_list<'a>(
    buffers: impl Iterator<Item = (&'a [f32], usize)>,
    frames: usize,
    dst: &mut Planar,
    window_first: usize,
) {
    let mut first = 0;
    for (src, channels) in buffers {
        deinterleave(src, channels, first, frames, dst, window_first);
        first += channels;
    }
    let covered = first.saturating_sub(window_first);
    dst.clear_range(covered..dst.channels(), frames);
}

/// Copies the columns of one interleaved buffer that fall inside the
/// window into planar channels, and zeroes those channels' frames (up to
/// `frames`) that the buffer does not hold. `buffer_first` is the global
/// index of the buffer's first column.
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
    let wanted = frames.min(dst.capacity());
    let frames = wanted.min(src.len() / src_channels);
    if frames < wanted {
        for col in 0..src_channels {
            let ch = (buffer_first + col).checked_sub(window_first);
            if let Some(ch) = ch.filter(|&c| c < dst.channels()) {
                dst.channel_mut(ch, wanted)[frames..].fill(0.0);
            }
        }
    }
    if frames == 0 {
        return;
    }
    if src_channels == 1 {
        if let Some(ch) = buffer_first
            .checked_sub(window_first)
            .filter(|&c| c < dst.channels())
        {
            dst.channel_mut(ch, frames).copy_from_slice(&src[..frames]);
        }
        return;
    }
    let n_dst = dst.channels();
    let (data, stride) = dst.raw_mut();
    #[cfg(target_arch = "aarch64")]
    if src_channels == 2 && buffer_first == window_first && n_dst >= 2 {
        use core::arch::aarch64::{vld2q_f32, vst1q_f32};
        let body = frames & !3;
        let s_ptr = src.as_ptr();
        let l_ptr = data.as_mut_ptr();
        // SAFETY: n_dst >= 2 so channel 1 starts at `stride`; `frames <= dst.capacity() <= stride`.
        let r_ptr = unsafe { l_ptr.add(stride) };
        let mut f = 0;
        while f < body {
            // SAFETY: `f + 4 <= body <= frames`, so `2 * (f + 4) <= src.len()` and `f + 4 <= stride`.
            unsafe {
                let pair = vld2q_f32(s_ptr.add(f * 2));
                vst1q_f32(l_ptr.add(f), pair.0);
                vst1q_f32(r_ptr.add(f), pair.1);
            }
            f += 4;
        }
        while f < frames {
            data[f] = src[f * 2];
            data[stride + f] = src[f * 2 + 1];
            f += 1;
        }
        return;
    }
    // Single sequential pass over `src` avoids `src_channels` strided cache-line walks.
    let mut map = [(0usize, 0usize); 64];
    let mut mapped = 0usize;
    for col in 0..src_channels {
        let Some(ch) = (buffer_first + col).checked_sub(window_first) else {
            continue;
        };
        if ch < n_dst {
            if mapped < map.len() {
                map[mapped] = (col, ch * stride);
                mapped += 1;
            } else {
                for (f, frame) in src[..frames * src_channels]
                    .chunks_exact(src_channels)
                    .enumerate()
                {
                    data[ch * stride + f] = frame[col];
                }
            }
        }
    }
    for (f, frame) in src[..frames * src_channels]
        .chunks_exact(src_channels)
        .enumerate()
    {
        for &(col, base) in &map[..mapped] {
            data[base + f] = frame[col];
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
    if frames == 0 {
        return;
    }
    if dst_channels == 1 {
        match buffer_first
            .checked_sub(window_first)
            .filter(|&c| c < src.channels())
        {
            Some(ch) => {
                let plane = src.channel(ch, frames);
                dst[..plane.len()].copy_from_slice(plane);
                dst[plane.len()..frames].fill(0.0);
            }
            None => dst[..frames].fill(0.0),
        }
        return;
    }
    let total = frames * dst_channels;
    let active_frames = frames.min(src.capacity());
    let (data, stride) = src.raw();
    #[cfg(target_arch = "aarch64")]
    if dst_channels == 2 && buffer_first == window_first && src.channels() >= 2 {
        use core::arch::aarch64::{float32x4x2_t, vld1q_f32, vst2q_f32};
        let body = active_frames & !3;
        let l_ptr = data.as_ptr();
        // SAFETY: `src.channels() >= 2` so channel 1 starts at `stride`.
        let r_ptr = unsafe { l_ptr.add(stride) };
        let d_ptr = dst.as_mut_ptr();
        let mut f = 0;
        while f < body {
            // SAFETY: `f + 4 <= body <= active_frames <= frames`, so `2 * (f + 4) <= dst.len()`.
            unsafe {
                let l = vld1q_f32(l_ptr.add(f));
                let r = vld1q_f32(r_ptr.add(f));
                vst2q_f32(d_ptr.add(f * 2), float32x4x2_t(l, r));
            }
            f += 4;
        }
        while f < active_frames {
            dst[f * 2] = data[f];
            dst[f * 2 + 1] = data[stride + f];
            f += 1;
        }
        if active_frames < frames {
            dst[active_frames * 2..total].fill(0.0);
        }
        return;
    }
    dst[..total].fill(0.0);
    let mut map = [(0usize, 0usize); 64];
    let mut mapped = 0usize;
    for col in 0..dst_channels {
        let Some(ch) = (buffer_first + col)
            .checked_sub(window_first)
            .filter(|&c| c < src.channels())
        else {
            continue;
        };
        if mapped < map.len() {
            map[mapped] = (col, ch * stride);
            mapped += 1;
        } else {
            for (f, frame) in dst[..active_frames * dst_channels]
                .chunks_exact_mut(dst_channels)
                .enumerate()
            {
                frame[col] = data[ch * stride + f];
            }
        }
    }
    for (f, frame) in dst[..active_frames * dst_channels]
        .chunks_exact_mut(dst_channels)
        .enumerate()
    {
        for &(col, base) in &map[..mapped] {
            frame[col] = data[base + f];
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

    /// A scratch whose every sample is stale (9.0).
    fn dirty(channels: usize, capacity: usize) -> Planar {
        let mut p = Planar::new(channels, capacity);
        for ch in 0..channels {
            p.channel_mut(ch, capacity).fill(9.0);
        }
        p
    }

    #[test]
    fn a_null_or_short_buffer_is_silence_not_the_last_cycle() {
        // A null buffer (no samples) of two channels, then a mono buffer
        // holding 2 of the 4 frames, then nothing for the last channel.
        let mut p = dirty(4, 4);
        let buffers: [(&[f32], usize); 2] = [(&[], 2), (&[5.0, 6.0], 1)];
        deinterleave_list(buffers.into_iter(), 4, &mut p, 0);
        assert_eq!(p.channel(0, 4), &[0.0; 4]);
        assert_eq!(p.channel(1, 4), &[0.0; 4]);
        assert_eq!(p.channel(2, 4), &[5.0, 6.0, 0.0, 0.0]);
        assert_eq!(p.channel(3, 4), &[0.0; 4]);
        // A short stereo buffer: one whole frame of the four.
        let mut p = dirty(2, 4);
        deinterleave(&[1.0, 2.0, 3.0], 2, 0, 4, &mut p, 0);
        assert_eq!(p.channel(0, 4), &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(p.channel(1, 4), &[2.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_list_fills_the_window_and_zeroes_channels_no_buffer_covers() {
        // Global channels 0-1 are another sub-device's; ours are 2 and 3,
        // and the list ends after 2.
        let mut p = dirty(2, 4);
        let buffers: [(&[f32], usize); 2] = [(&[7.0; 4], 2), (&[5.0, 6.0], 1)];
        deinterleave_list(buffers.into_iter(), 2, &mut p, 2);
        assert_eq!(p.channel(0, 2), &[5.0, 6.0]);
        assert_eq!(p.channel(1, 2), &[0.0, 0.0]);
        // Frames past the cycle are not touched.
        assert_eq!(p.channel(1, 4)[2..], [9.0, 9.0]);
    }

    /// Eleven frames: two vector bodies of four and a scalar tail of three.
    const STEREO_FRAMES: usize = 11;

    #[test]
    fn stereo_deinterleaves_like_the_scalar_reference_past_a_vector_body() {
        let src: Vec<f32> = (0..STEREO_FRAMES * 2).map(|i| i as f32 + 1.0).collect();
        let mut p = dirty(2, 16);
        deinterleave(&src, 2, 0, STEREO_FRAMES, &mut p, 0);
        let left: Vec<f32> = src.iter().step_by(2).copied().collect();
        let right: Vec<f32> = src.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(p.channel(0, STEREO_FRAMES), left.as_slice());
        assert_eq!(p.channel(1, STEREO_FRAMES), right.as_slice());
    }

    #[test]
    fn stereo_interleaves_like_the_scalar_reference_past_a_vector_body() {
        let mut p = Planar::new(2, 16);
        for f in 0..STEREO_FRAMES {
            p.channel_mut(0, 16)[f] = f as f32 + 1.0;
            p.channel_mut(1, 16)[f] = -(f as f32) - 1.0;
        }
        let mut dst = [7.0; STEREO_FRAMES * 2];
        interleave(&p, 0, &mut dst, 2, 0, STEREO_FRAMES);
        let expected: Vec<f32> = (0..STEREO_FRAMES)
            .flat_map(|f| [f as f32 + 1.0, -(f as f32) - 1.0])
            .collect();
        assert_eq!(dst.as_slice(), expected.as_slice());
    }

    #[test]
    fn stereo_interleave_pads_past_capacity() {
        // The device asks for 12 frames of a scratch that holds 9.
        let mut p = Planar::new(2, 9);
        for f in 0..9 {
            p.channel_mut(0, 9)[f] = f as f32 + 1.0;
            p.channel_mut(1, 9)[f] = -(f as f32) - 1.0;
        }
        let mut dst = [7.0; 24];
        interleave(&p, 0, &mut dst, 2, 0, 12);
        let mut expected: Vec<f32> = (0..9)
            .flat_map(|f| [f as f32 + 1.0, -(f as f32) - 1.0])
            .collect();
        expected.resize(24, 0.0);
        assert_eq!(dst.as_slice(), expected.as_slice());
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
