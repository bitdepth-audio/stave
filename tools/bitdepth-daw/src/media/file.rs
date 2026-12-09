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
    /// Bytes a frame: the header's block align, where it holds the samples.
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
        // A frame is as long as the header's block align says: a sample
        // may sit in the low bytes of a wider slot (24 bits in four bytes).
        // An align too small for the samples (some writers leave it 0), or
        // one that is not a slot of up to eight bytes a channel, is not
        // believed: the samples are taken as packed.
        let packed = channels * usize::from(bits / 8);
        let stated = usize::from(u16_at(&fmt, 12));
        let slots = stated > packed && stated <= channels * 8 && stated % channels == 0;
        let align = if slots { stated } else { packed };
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
        // Each sample's slot: its bytes are the slot's first ones.
        let (ch, width) = (self.channels, self.align / self.channels);
        match self.sample {
            Sample::Float32 => decode(scratch, out, ch, n, width, |b| {
                f32::from_le_bytes([b[0], b[1], b[2], b[3]])
            }),
            Sample::Int(bits) => {
                // As hound decodes, then `stave_host::wav` scales.
                let scale = 1.0 / (1i64 << (bits - 1)) as f32;
                match bits {
                    8 => decode(scratch, out, ch, n, width, |b| {
                        (i32::from(b[0]) - 128) as f32 * scale
                    }),
                    16 => decode(scratch, out, ch, n, width, |b| {
                        i32::from(i16::from_le_bytes([b[0], b[1]])) as f32 * scale
                    }),
                    24 => decode(scratch, out, ch, n, width, |b| {
                        (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 * scale
                    }),
                    _ => decode(scratch, out, ch, n, width, |b| {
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

/// Deinterleave `n` frames of samples in `width`-byte slots.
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

    /// A RIFF/WAVE file of `chunks`, in order (odd bodies padded).
    fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        for (id, b) in chunks {
            body.extend_from_slice(*id);
            body.extend_from_slice(&(b.len() as u32).to_le_bytes());
            body.extend_from_slice(b);
            body.resize(body.len() + b.len() % 2, 0);
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A 16-byte format chunk: two channels at 44.1 kHz, `bits` a sample
    /// in frames of `bytes` bytes a channel.
    fn format(tag: u16, bits: u16, bytes: u16) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&tag.to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&44_100u32.to_le_bytes());
        f.extend_from_slice(&(44_100 * 2 * u32::from(bytes)).to_le_bytes());
        f.extend_from_slice(&(2 * bytes).to_le_bytes());
        f.extend_from_slice(&bits.to_le_bytes());
        f
    }

    /// `WAVE_FORMAT_EXTENSIBLE` for sub-format `tag`: `valid` bits of a
    /// `bits`-bit container.
    fn extensible(tag: u16, bits: u16, valid: u16) -> Vec<u8> {
        let mut f = format(0xFFFE, bits, bits / 8);
        f.extend_from_slice(&22u16.to_le_bytes());
        f.extend_from_slice(&valid.to_le_bytes());
        f.extend_from_slice(&3u32.to_le_bytes());
        f.extend_from_slice(&tag.to_le_bytes());
        f.extend_from_slice(&[0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        f
    }

    /// `values` as little-endian integers of `bytes` bytes (one byte:
    /// unsigned).
    fn integers(bytes: usize, values: &[i32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|&v| {
                let v = if bytes == 1 { v + 128 } else { v };
                v.to_le_bytes()[..bytes].to_vec()
            })
            .collect()
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// `values` over 2^(`bits` − 1).
    fn scaled(bits: u32, values: &[i32]) -> Vec<f32> {
        let scale = 1.0 / (1i64 << (bits - 1)) as f32;
        values.iter().map(|&v| v as f32 * scale).collect()
    }

    const I8: [i32; 6] = [0, 1, -1, 127, -128, 64];
    const I16: [i32; 6] = [0, 1000, -1000, 32_767, -32_768, 12_345];
    const I24: [i32; 6] = [0, 1, -1, 8_388_607, -8_388_608, 1_234_567];
    const I32: [i32; 6] = [0, 256, -256, i32::MAX, i32::MIN, 123_456_789];
    const F32: [f32; 6] = [0.0, 0.5, -1.0, 1.5, -0.25, 1.0e-3];

    /// 16-bit PCM under `format`.
    fn pcm16(format: Vec<u8>) -> Vec<u8> {
        riff(&[(b"fmt ", format), (b"data", integers(2, &I16))])
    }

    /// `file` with `bytes` written over offset `at`.
    fn patched(mut file: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
        file[at..at + bytes.len()].copy_from_slice(bytes);
        file
    }

    /// One kind of file and what each reader makes of it: the samples
    /// (interleaved), or `None` where it refuses the file.
    struct Case {
        name: &'static str,
        file: Vec<u8>,
        /// `stave_host::wav::read`.
        whole: Option<Vec<f32>>,
        /// [`Layout`].
        pieces: Option<Vec<f32>>,
    }

    fn cases() -> Vec<Case> {
        let both = |name, file, samples: Vec<f32>| Case {
            name,
            file,
            whole: Some(samples.clone()),
            pieces: Some(samples),
        };
        let pieces_only = |name, file, samples: Vec<f32>| Case {
            name,
            file,
            whole: None,
            pieces: Some(samples),
        };
        let neither = |name, file| Case {
            name,
            file,
            whole: None,
            pieces: None,
        };
        let plain = |tag: u16, bits: u16, data: Vec<u8>| {
            riff(&[(b"fmt ", format(tag, bits, bits / 8)), (b"data", data)])
        };
        let wide = |tag: u16, bits: u16, valid: u16, data: Vec<u8>| {
            riff(&[(b"fmt ", extensible(tag, bits, valid)), (b"data", data)])
        };
        let sixteen = scaled(16, &I16);
        // Byte offsets in a file that opens with a 16-byte format chunk.
        let (channels, byte_rate, frame, data_size) = (22, 28, 32, 40);
        let left_justified: Vec<i32> = I24.iter().map(|v| v << 8).collect();
        let low_three: Vec<u8> = I24
            .iter()
            .flat_map(|v| (*v as u32 & 0x00FF_FFFF).to_le_bytes())
            .collect();
        vec![
            both("8-bit", plain(1, 8, integers(1, &I8)), scaled(8, &I8)),
            both("16-bit", plain(1, 16, integers(2, &I16)), sixteen.clone()),
            both("24-bit", plain(1, 24, integers(3, &I24)), scaled(24, &I24)),
            both("32-bit", plain(1, 32, integers(4, &I32)), scaled(32, &I32)),
            both("float", plain(3, 32, floats(&F32)), F32.to_vec()),
            both(
                "16-bit, WAVEFORMATEX",
                pcm16([format(1, 16, 2), vec![0, 0]].concat()),
                sixteen.clone(),
            ),
            both(
                "float, WAVEFORMATEX",
                riff(&[
                    (b"fmt ", [format(3, 32, 4), vec![0, 0]].concat()),
                    (b"data", floats(&F32)),
                ]),
                F32.to_vec(),
            ),
            both(
                "16-bit, extensible",
                wide(1, 16, 16, integers(2, &I16)),
                sixteen.clone(),
            ),
            both(
                "24-bit, extensible",
                wide(1, 24, 24, integers(3, &I24)),
                scaled(24, &I24),
            ),
            both(
                "32-bit, extensible",
                wide(1, 32, 32, integers(4, &I32)),
                scaled(32, &I32),
            ),
            both(
                "float, extensible",
                wide(3, 32, 32, floats(&F32)),
                F32.to_vec(),
            ),
            both(
                "a chunk after the samples",
                riff(&[
                    (b"fmt ", format(1, 16, 2)),
                    (b"data", integers(2, &I16)),
                    (b"note", vec![1, 2, 3]),
                ]),
                sixteen.clone(),
            ),
            // The two disagree: 24 valid bits at the top of a 32-bit
            // container (where the format puts them) read whole here,
            // and as the low three bytes there.
            Case {
                name: "24 valid bits of 32, extensible",
                file: wide(1, 32, 24, integers(4, &left_justified)),
                whole: Some(scaled(
                    24,
                    &left_justified
                        .iter()
                        .map(|v| (v << 8) >> 8)
                        .collect::<Vec<_>>(),
                )),
                pieces: Some(scaled(24, &I24)),
            },
            // A 24-bit header with four-byte frames. (Read here three
            // bytes at a time, across the frames, it played as noise.)
            both(
                "24-bit in four-byte frames",
                riff(&[(b"fmt ", format(1, 24, 4)), (b"data", low_three.clone())]),
                scaled(24, &I24),
            ),
            pieces_only(
                "16-bit in four-byte frames",
                riff(&[
                    (b"fmt ", format(1, 16, 4)),
                    (
                        b"data",
                        I16.iter()
                            .flat_map(|v| (*v as u16 as u32).to_le_bytes())
                            .collect(),
                    ),
                ]),
                sixteen.clone(),
            ),
            pieces_only(
                "the format after the samples",
                riff(&[(b"data", integers(2, &I16)), (b"fmt ", format(1, 16, 2))]),
                sixteen.clone(),
            ),
            pieces_only(
                "an odd chunk first",
                riff(&[
                    (b"note", vec![1, 2, 3]),
                    (b"fmt ", format(1, 16, 2)),
                    (b"data", integers(2, &I16)),
                ]),
                sixteen.clone(),
            ),
            pieces_only(
                "a 20-byte format chunk",
                pcm16([format(1, 16, 2), vec![0; 4]].concat()),
                sixteen.clone(),
            ),
            pieces_only(
                "a data size never filled in",
                patched(pcm16(format(1, 16, 2)), data_size, &[0xFF; 4]),
                sixteen.clone(),
            ),
            pieces_only(
                "cut short",
                pcm16(format(1, 16, 2))[..44 + 8].to_vec(),
                sixteen[..4].to_vec(),
            ),
            pieces_only(
                "no frame size",
                patched(pcm16(format(1, 16, 2)), frame, &[0, 0]),
                sixteen.clone(),
            ),
            pieces_only(
                "a wrong byte rate",
                patched(pcm16(format(1, 16, 2)), byte_rate, &[1, 0, 0, 0]),
                sixteen,
            ),
            neither("64-bit float", plain(3, 64, vec![0; 16])),
            neither("ADPCM", plain(2, 16, vec![0; 8])),
            neither("RF64", patched(pcm16(format(1, 16, 2)), 0, b"RF64")),
            neither(
                "no channels",
                patched(pcm16(format(1, 16, 2)), channels, &[0, 0]),
            ),
        ]
    }

    /// Samples in frames wider than they need decode to the bit as the
    /// same samples packed, whole and in pieces from any frame.
    #[test]
    fn samples_in_wider_frames_decode_as_the_packed_ones_do() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-align-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slots: Vec<u8> = I24
            .iter()
            .flat_map(|v| (*v as u32 & 0x00FF_FFFF).to_le_bytes())
            .collect();
        let files = [
            ("packed", format(1, 24, 3), integers(3, &I24)),
            ("wide", format(1, 24, 4), slots),
        ];
        let [packed, wide] = files.map(|(name, format, data)| {
            let p = dir.join(format!("{name}.wav"));
            std::fs::write(&p, riff(&[(b"fmt ", format), (b"data", data)])).unwrap();
            Layout::open(&p).unwrap()
        });
        assert_eq!((wide.channels, wide.frames, wide.rate), (2, 3, 44_100));
        let whole = wide.read_all().unwrap();
        assert_eq!(whole, packed.read_all().unwrap());
        let (left, right): (Vec<i32>, Vec<i32>) = (
            I24.iter().copied().step_by(2).collect(),
            I24.iter().copied().skip(1).step_by(2).collect(),
        );
        assert_eq!(whole, [scaled(24, &left), scaled(24, &right)]);
        assert_eq!(whole, stave_host::wav::read(&wide.path).unwrap().channels);
        // From the second frame, and past the end.
        let mut f = File::open(&wide.path).unwrap();
        let (mut a, mut b) = (vec![9.0; 3], vec![9.0; 3]);
        wide.read_into(&mut f, 1, &mut [&mut a, &mut b], &mut Vec::new())
            .unwrap();
        assert_eq!(a, [whole[0][1], whole[0][2], 0.0]);
        assert_eq!(b, [whole[1][1], whole[1][2], 0.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The formats each reader reads, and where they part: the union is
    /// what one reader for both has to read.
    #[test]
    fn what_each_reader_reads() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-readers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let interleaved = |channels: Vec<Vec<f32>>| -> Vec<f32> {
            (0..channels[0].len())
                .flat_map(|i| channels.iter().map(move |c| c[i]))
                .collect()
        };
        for case in cases() {
            let p = dir.join("case.wav");
            std::fs::write(&p, &case.file).unwrap();
            let whole = stave_host::wav::read(&p)
                .ok()
                .map(|a| interleaved(a.channels));
            let pieces = Layout::open(&p)
                .and_then(|l| l.read_all())
                .ok()
                .map(interleaved);
            assert_eq!(whole, case.whole, "{}: stave_host::wav::read", case.name);
            assert_eq!(pieces, case.pieces, "{}: Layout", case.name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
