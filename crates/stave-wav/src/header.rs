//! A WAV's header, parsed from any seekable reader, and its frames read
//! in pieces.

use std::io::{self, Read, Seek, SeekFrom};

use crate::{Error, Format, Sample};

/// One RIFF chunk of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: [u8; 4],
    /// Byte offset of its body.
    pub at: u64,
    /// Bytes in its body: what it declares, bounded by the file's end.
    pub len: u64,
}

/// What a WAV holds and where.
///
/// Read as the format's writers have written it, not only as the
/// specification puts it:
///
/// - Chunks come in any order (`fmt ` after `data` too), odd ones padded
///   to an even length; the first `fmt ` and the first `data` are the
///   file's.
/// - A `data` size past the file's end (never filled in, or the file cut
///   short) is bounded by the file's end; a last part-frame is dropped.
/// - `WAVE_FORMAT_EXTENSIBLE` is read by its sub-format. Its valid bits
///   are not needed: they sit at the top of the container, so the
///   container read whole is the sample.
/// - Integer samples of 1 to 32 bits take the bytes that hold them (a
///   depth that does not fill its bytes is at their top, as the
///   specification puts it), in frames as long as the block align says
///   where that is wider than the samples packed: the sample opens its
///   slot. A block align too small for the samples (some writers leave it
///   0), or one that is not a whole slot of up to eight bytes a channel,
///   is not believed: the samples are taken as packed.
/// - The byte rate is not read.
#[derive(Clone, Debug)]
pub struct Header {
    pub format: Format,
    pub frames: u64,
    /// Every chunk, in file order.
    pub chunks: Vec<Chunk>,
    /// Byte offset of the first sample.
    data: u64,
    /// Bytes a sample's slot.
    width: usize,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// The first `limit` bytes of `chunk`'s body.
fn body<R: Read + Seek>(r: &mut R, chunk: &Chunk, limit: u64) -> io::Result<Vec<u8>> {
    let mut b = vec![0u8; chunk.len.min(limit) as usize];
    r.seek(SeekFrom::Start(chunk.at))?;
    r.read_exact(&mut b)?;
    Ok(b)
}

/// `WAVE_FORMAT_EXTENSIBLE`: the format's tag opens the sub-format GUID.
const EXTENSIBLE: u16 = 0xFFFE;

/// Frames a piece when a run of them is read to the end.
const PIECE: usize = 1 << 16;

impl Header {
    /// Parse the header of the WAV `r` holds.
    pub fn read<R: Read + Seek>(r: &mut R) -> Result<Header, Error> {
        let size = r.seek(SeekFrom::End(0))?;
        let mut head = [0u8; 12];
        r.seek(SeekFrom::Start(0))?;
        if size < 12 {
            return Err(Error::NotWav);
        }
        r.read_exact(&mut head)?;
        if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            return Err(Error::NotWav);
        }
        let mut chunks = Vec::new();
        let mut at = 12u64;
        while at + 8 <= size {
            let mut ch = [0u8; 8];
            r.seek(SeekFrom::Start(at))?;
            r.read_exact(&mut ch)?;
            let declared = u64::from(u32_at(&ch, 4));
            let body = at + 8;
            chunks.push(Chunk {
                id: [ch[0], ch[1], ch[2], ch[3]],
                at: body,
                len: declared.min(size - body),
            });
            at = body + declared + (declared & 1);
        }
        let find = |id: &[u8; 4]| chunks.iter().find(|c| &c.id == id);
        let fmt = match find(b"fmt ") {
            Some(c) if c.len >= 16 => body(r, c, 40)?,
            _ => return Err(Error::NoFormat),
        };
        let data = *find(b"data").ok_or(Error::NoData)?;
        let mut tag = u16_at(&fmt, 0);
        if tag == EXTENSIBLE && fmt.len() >= 26 {
            tag = u16_at(&fmt, 24);
        }
        let channels = u16_at(&fmt, 2);
        let bits = u16_at(&fmt, 14);
        let sample = match (tag, bits) {
            (3, 32) => Sample::F32,
            (3, 64) => Sample::F64,
            (1, 1..=8) => Sample::U8,
            (1, 9..=16) => Sample::I16,
            (1, 17..=24) => Sample::I24,
            (1, 25..=32) => Sample::I32,
            _ => return Err(Error::Unsupported { tag, bits }),
        };
        if channels == 0 {
            return Err(Error::NoChannels);
        }
        let n = usize::from(channels);
        let stated = usize::from(u16_at(&fmt, 12));
        let slots = stated > n * sample.bytes() && stated <= n * 8 && stated % n == 0;
        let width = if slots { stated / n } else { sample.bytes() };
        Ok(Header {
            format: Format {
                rate: u32_at(&fmt, 4),
                channels,
                sample,
            },
            frames: data.len / (n * width) as u64,
            chunks,
            data: data.at,
            width,
        })
    }

    /// Bytes a frame in this file (the block align, where it is believed).
    pub fn frame_bytes(&self) -> usize {
        usize::from(self.format.channels) * self.width
    }

    /// The file's length in seconds.
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(self.format.rate)
    }

    /// The body of the first chunk named `id`, at most `limit` bytes of it.
    pub fn chunk<R: Read + Seek>(
        &self,
        r: &mut R,
        id: &[u8; 4],
        limit: u64,
    ) -> io::Result<Option<Vec<u8>>> {
        let found = self.chunks.iter().find(|c| &c.id == id);
        found.map(|c| body(r, c, limit)).transpose()
    }

    /// Decode frames `from..from + out[0].len()` (clamped to the file;
    /// frames past its end read as silence) into `out`, one slice a
    /// channel (the file's first channels where `out` has fewer; silence
    /// in those it has beyond the file's). `scratch` holds the raw bytes between calls: nothing is
    /// allocated once it has grown to a call's size.
    pub fn read_frames<R: Read + Seek>(
        &self,
        r: &mut R,
        from: u64,
        out: &mut [&mut [f32]],
        scratch: &mut Vec<u8>,
    ) -> io::Result<()> {
        let want = out.first().map_or(0, |c| c.len());
        let n = want.min(usize::try_from(self.frames.saturating_sub(from)).unwrap_or(usize::MAX));
        let channels = usize::from(self.format.channels);
        for (c, o) in out.iter_mut().enumerate() {
            o[if c < channels { n } else { 0 }..].fill(0.0);
        }
        if n == 0 {
            return Ok(());
        }
        let align = self.frame_bytes();
        scratch.resize(n * align, 0);
        r.seek(SeekFrom::Start(self.data + from * align as u64))?;
        r.read_exact(scratch)?;
        self.format
            .sample
            .decode(scratch, channels, self.width, out);
        Ok(())
    }

    /// At most `frames` frames from frame `start` (clamped to the file),
    /// one `Vec` a channel, read a piece at a time: the raw bytes held
    /// are a piece's, not the run's.
    pub fn read_range<R: Read + Seek>(
        &self,
        r: &mut R,
        start: u64,
        frames: usize,
    ) -> io::Result<Vec<Vec<f32>>> {
        let start = start.min(self.frames);
        let frames = frames.min(usize::try_from(self.frames - start).unwrap_or(usize::MAX));
        let mut channels = vec![vec![0.0f32; frames]; usize::from(self.format.channels)];
        let mut scratch = Vec::new();
        let mut done = 0;
        while done < frames {
            let n = PIECE.min(frames - done);
            let mut outs: Vec<&mut [f32]> = channels
                .iter_mut()
                .map(|c| &mut c[done..done + n])
                .collect();
            self.read_frames(r, start + done as u64, &mut outs, &mut scratch)?;
            done += n;
        }
        Ok(channels)
    }
}
