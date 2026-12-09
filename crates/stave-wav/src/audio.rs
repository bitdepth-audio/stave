//! A whole WAV at once: every channel in memory.

use std::io::{Read, Seek, Write};

use crate::{Error, Format, Header, Sample};

/// A WAV's rate and its channels, one `Vec` each.
#[derive(Clone, Debug, PartialEq)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

/// Frames encoded a piece.
const PIECE: usize = 1 << 14;

/// Read the whole WAV `r` holds.
pub fn read<R: Read + Seek>(r: &mut R) -> Result<Audio, Error> {
    let header = Header::read(r)?;
    Ok(Audio {
        sample_rate: header.format.rate,
        channels: header.read_range(r, 0, usize::MAX)?,
    })
}

/// How many channels `channels` are and how many frames each holds, where
/// a WAV can hold them: at least one channel, at most a header's count,
/// all of one length. [`write()`] refuses the rest; a caller that makes a
/// file to write into asks first.
pub fn shape(channels: &[impl AsRef<[f32]>]) -> Result<(u16, usize), Error> {
    let lengths: Vec<usize> = channels.iter().map(|c| c.as_ref().len()).collect();
    if lengths.windows(2).any(|w| w[0] != w[1]) {
        return Err(Error::MismatchedChannelLengths { lengths });
    }
    let count = u16::try_from(channels.len()).ok().filter(|c| *c > 0);
    let count = count.ok_or(Error::TooManyChannels {
        channels: channels.len(),
    })?;
    Ok((count, lengths[0]))
}

/// Write `channels` (a [`shape`] a WAV holds) to `w` as a WAV of
/// `sample`s at `rate`.
pub fn write<W: Write>(
    w: &mut W,
    rate: u32,
    sample: Sample,
    channels: &[impl AsRef<[f32]>],
) -> Result<(), Error> {
    let (count, frames) = shape(channels)?;
    let format = Format {
        rate,
        channels: count,
        sample,
    };
    w.write_all(&format.header(Some(frames as u64))?)?;
    let mut bytes = Vec::with_capacity(PIECE.min(frames) * format.frame_bytes());
    for from in (0..frames).step_by(PIECE) {
        bytes.clear();
        let piece = from..frames.min(from + PIECE);
        let interleaved = piece.flat_map(|i| channels.iter().map(move |c| c.as_ref()[i]));
        sample.encode(interleaved, &mut bytes);
        w.write_all(&bytes)?;
    }
    if frames * format.frame_bytes() % 2 == 1 {
        w.write_all(&[0])?;
    }
    Ok(())
}
