//! A WAV file read in pieces: its header parsed once, then any run of
//! frames decoded on demand to planar f32, exactly as a whole-file read
//! (`stave_host::wav::read`) decodes it. Streamed clips and freezes read
//! their audio this way, a chunk at a time, instead of holding the file.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How a WAV's samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// Integer PCM of this many bits (8 is unsigned, the rest signed).
    Int(u16),
    Float32,
}

/// A song-time span of a sparse file (a freeze that stores only what is
/// heard): `len` frames from file frame `offset` play at `at` frames after
/// the file's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub at: u64,
    pub offset: u64,
    pub len: u64,
}

/// The RIFF chunk listing a sparse file's spans: `at`, `offset`, `len` as
/// little-endian u64s, one triple a span.
pub const SPANS: &[u8; 4] = b"bspn";

/// What a WAV holds and where.
#[derive(Clone, Debug)]
pub struct Layout {
    pub path: PathBuf,
    pub rate: u32,
    pub channels: usize,
    pub frames: u64,
    pub sample: Sample,
    /// Byte offset of the first sample.
    data: u64,
    /// Bytes a frame.
    align: usize,
    /// A sparse file's spans (see [`Span`]).
    pub spans: Option<Vec<Span>>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Layout {
    /// Parse `path`'s header.
    pub fn open(path: &Path) -> Result<Layout, String> {
        let fail = |e: String| format!("{}: {e}", path.display());
        let mut f = File::open(path).map_err(|e| fail(e.to_string()))?;
        let size = f.metadata().map_err(|e| fail(e.to_string()))?.len();
        let mut head = [0u8; 12];
        f.read_exact(&mut head)
            .map_err(|_| fail("not a WAV file".into()))?;
        if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            return Err(fail("not a WAV file".into()));
        }
        let (mut fmt, mut data, mut spans) = (None, None, None);
        let mut at = 12u64;
        while at + 8 <= size {
            let mut ch = [0u8; 8];
            f.seek(SeekFrom::Start(at))
                .and_then(|_| f.read_exact(&mut ch))
                .map_err(|e| fail(e.to_string()))?;
            let len = u64::from(u32_at(&ch, 4));
            let body = at + 8;
            match &ch[0..4] {
                b"fmt " => {
                    let mut b = vec![0u8; len.min(64) as usize];
                    f.read_exact(&mut b).map_err(|e| fail(e.to_string()))?;
                    fmt = Some(b);
                }
                b"data" => {
                    // A data chunk's size can be wrong (a crashed writer):
                    // the file's end bounds it.
                    data = Some((body, len.min(size - body)));
                }
                id if id == SPANS => {
                    let mut b = vec![0u8; len.min(1 << 24) as usize];
                    f.read_exact(&mut b).map_err(|e| fail(e.to_string()))?;
                    let word =
                        |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap_or_default());
                    spans = Some(
                        b.chunks_exact(24)
                            .enumerate()
                            .map(|(k, _)| Span {
                                at: word(24 * k),
                                offset: word(24 * k + 8),
                                len: word(24 * k + 16),
                            })
                            .collect(),
                    );
                }
                _ => {}
            }
            at = body + len + (len & 1);
        }
        let fmt = fmt
            .filter(|b| b.len() >= 16)
            .ok_or_else(|| fail("no format chunk".into()))?;
        let (data, bytes) = data.ok_or_else(|| fail("no data chunk".into()))?;
        let mut tag = u16_at(&fmt, 0);
        // WAVE_FORMAT_EXTENSIBLE: the real tag opens the sub-format GUID.
        if tag == 0xFFFE && fmt.len() >= 26 {
            tag = u16_at(&fmt, 24);
        }
        let channels = usize::from(u16_at(&fmt, 2));
        let rate = u32_at(&fmt, 4);
        let bits = u16_at(&fmt, 14);
        let sample = match (tag, bits) {
            (3, 32) => Sample::Float32,
            (1, 8 | 16 | 24 | 32) => Sample::Int(bits),
            _ => {
                return Err(fail(format!(
                    "unsupported WAV sample format (tag {tag}, {bits} bits)"
                )))
            }
        };
        if channels == 0 {
            return Err(fail("no channels".into()));
        }
        let align = channels * usize::from(bits / 8);
        Ok(Layout {
            path: path.to_path_buf(),
            rate,
            channels,
            frames: bytes / align as u64,
            sample,
            data,
            align,
            spans,
        })
    }

    /// Decode frames `from..from + out[0].len()` (clamped to the file;
    /// frames past its end read as silence) into `out`, one slice a
    /// channel. `scratch` holds the raw bytes between calls.
    pub fn read_into(
        &self,
        file: &mut File,
        from: u64,
        out: &mut [&mut [f32]],
        scratch: &mut Vec<u8>,
    ) -> Result<(), String> {
        let want = out.first().map_or(0, |c| c.len());
        let n = want.min(self.frames.saturating_sub(from) as usize);
        for c in out.iter_mut() {
            c[n..].fill(0.0);
        }
        if n == 0 {
            return Ok(());
        }
        scratch.resize(n * self.align, 0);
        file.seek(SeekFrom::Start(self.data + from * self.align as u64))
            .and_then(|_| file.read_exact(scratch))
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        let ch = self.channels;
        match self.sample {
            Sample::Float32 => decode(scratch, out, ch, n, 4, |b| {
                f32::from_le_bytes([b[0], b[1], b[2], b[3]])
            }),
            Sample::Int(bits) => {
                // As hound decodes, then `stave_host::wav` scales.
                let scale = 1.0 / (1i64 << (bits - 1)) as f32;
                match bits {
                    8 => decode(scratch, out, ch, n, 1, |b| {
                        (i32::from(b[0]) - 128) as f32 * scale
                    }),
                    16 => decode(scratch, out, ch, n, 2, |b| {
                        i32::from(i16::from_le_bytes([b[0], b[1]])) as f32 * scale
                    }),
                    24 => decode(scratch, out, ch, n, 3, |b| {
                        (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 * scale
                    }),
                    _ => decode(scratch, out, ch, n, 4, |b| {
                        i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 * scale
                    }),
                }
            }
        }
        Ok(())
    }

    /// The whole file, one `Vec` a channel.
    pub fn read_all(&self) -> Result<Vec<Vec<f32>>, String> {
        let mut file =
            File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let mut chans = vec![vec![0.0f32; self.frames as usize]; self.channels];
        let mut outs: Vec<&mut [f32]> = chans.iter_mut().map(|c| c.as_mut_slice()).collect();
        self.read_into(&mut file, 0, &mut outs, &mut Vec::new())?;
        Ok(chans)
    }
}

/// Deinterleave `n` frames of `width`-byte samples.
#[inline]
fn decode(
    raw: &[u8],
    out: &mut [&mut [f32]],
    ch: usize,
    n: usize,
    width: usize,
    get: impl Fn(&[u8]) -> f32,
) {
    for (i, frame) in raw[..n * ch * width].chunks_exact(ch * width).enumerate() {
        for (c, o) in out.iter_mut().enumerate() {
            o[i] = get(&frame[c * width..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bits: u16, float: bool, chans: &[Vec<f32>]) {
        let spec = hound::WavSpec {
            channels: chans.len() as u16,
            sample_rate: 44_100,
            bits_per_sample: bits,
            sample_format: if float {
                hound::SampleFormat::Float
            } else {
                hound::SampleFormat::Int
            },
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..chans[0].len() {
            for c in chans {
                if float {
                    w.write_sample(c[i]).unwrap();
                } else {
                    let max = ((1i64 << (bits - 1)) - 1) as f32;
                    let v = (c[i] * max).round() as i32;
                    if bits == 8 {
                        w.write_sample(v as i8).unwrap()
                    } else {
                        w.write_sample(v).unwrap()
                    }
                }
            }
        }
        w.finalize().unwrap();
    }

    /// Every format decodes exactly as the whole-file reader does, from
    /// any frame, and reads past the end as silence.
    #[test]
    fn pieces_decode_as_the_whole_file_reader_does() {
        let dir = std::env::temp_dir().join(format!("bitdepth-media-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let chans: Vec<Vec<f32>> = (0..2)
            .map(|c| {
                (0..1000)
                    .map(|i| ((i * (c + 3)) as f32 * 0.01).sin() * 0.9)
                    .collect()
            })
            .collect();
        for (bits, float) in [
            (8, false),
            (16, false),
            (24, false),
            (32, false),
            (32, true),
        ] {
            let p = dir.join(format!("{bits}-{float}.wav"));
            write(&p, bits, float, &chans);
            let whole = stave_host::wav::read(&p).unwrap().channels;
            let l = Layout::open(&p).unwrap();
            assert_eq!((l.channels, l.frames, l.rate), (2, 1000, 44_100));
            assert_eq!(l.read_all().unwrap(), whole, "{bits}-bit float={float}");
            let mut f = File::open(&p).unwrap();
            let (mut a, mut b) = (vec![9.0; 300], vec![9.0; 300]);
            l.read_into(&mut f, 850, &mut [&mut a, &mut b], &mut Vec::new())
                .unwrap();
            assert_eq!(&a[..150], &whole[0][850..]);
            assert!(a[150..].iter().chain(&b[150..]).all(|x| *x == 0.0));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
