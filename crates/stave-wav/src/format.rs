//! What a WAV's samples are, and the header that says so.

use crate::{Error, Sample};

/// Bytes in the header [`Format::header`] writes: the samples follow it.
pub const HEADER: usize = 44;

/// The sizes of a file whose length is not known.
const UNKNOWN: u32 = u32::MAX;

/// A WAV's rate, channel count and sample kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    pub sample: Sample,
}

impl Format {
    /// Bytes a frame, written packed: one sample a channel.
    pub const fn frame_bytes(&self) -> usize {
        self.channels as usize * self.sample.bytes()
    }

    /// The header of a file of `frames` frames, or of one whose length is
    /// not known yet (`None`: the sizes read 0xFFFFFFFF, which a reader
    /// bounds by the file's end). The plain 44 bytes whatever the format:
    /// a 16-byte `fmt ` chunk, then `data`.
    ///
    /// The samples follow, packed and interleaved
    /// ([`Sample::encode`]), then one zero byte where they come to an odd
    /// length (the RIFF size here counts it).
    pub fn header(&self, frames: Option<u64>) -> Result<[u8; HEADER], Error> {
        let align = u16::try_from(self.frame_bytes()).map_err(|_| Error::TooManyChannels {
            channels: usize::from(self.channels),
        })?;
        let (riff, data) = match frames {
            None => (UNKNOWN, UNKNOWN),
            Some(frames) => {
                let data = frames
                    .checked_mul(u64::from(align))
                    .and_then(|d| u32::try_from(d).ok())
                    .filter(|d| *d < u32::MAX - 64)
                    .ok_or(Error::TooLong)?;
                (36 + data + (data & 1), data)
            }
        };
        let mut h = [0u8; HEADER];
        let mut put = |at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
        put(0, b"RIFF");
        put(4, &riff.to_le_bytes());
        put(8, b"WAVEfmt ");
        put(16, &16u32.to_le_bytes());
        put(20, &self.sample.tag().to_le_bytes());
        put(22, &self.channels.to_le_bytes());
        put(24, &self.rate.to_le_bytes());
        put(
            28,
            &self.rate.saturating_mul(u32::from(align)).to_le_bytes(),
        );
        put(32, &align.to_le_bytes());
        put(34, &(8 * self.sample.bytes() as u16).to_le_bytes());
        put(36, b"data");
        put(40, &data.to_le_bytes());
        Ok(h)
    }
}
