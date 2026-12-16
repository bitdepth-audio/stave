//! A WAV file read in pieces: its header parsed once, then any run of
//! frames decoded on demand to planar f32, by the one WAV code
//! (`stave_wav`) every whole-file read goes through too. Streamed clips
//! and freezes read their audio this way, a chunk at a time, instead of
//! holding the file.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use stave_wav::Header;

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
    pub header: Header,
    /// A sparse file's spans (see [`Span`]).
    pub spans: Option<Vec<Span>>,
}

impl Layout {
    /// Parse `path`'s header.
    pub fn open(path: &Path) -> Result<Layout, String> {
        let fail = |e: String| format!("{}: {e}", path.display());
        let mut f = BufReader::new(File::open(path).map_err(|e| fail(e.to_string()))?);
        let header = Header::read(&mut f).map_err(|e| fail(e.to_string()))?;
        let spans = header
            .chunk(&mut f, SPANS, 1 << 24)
            .map_err(|e| fail(e.to_string()))?
            .map(|b| {
                let word = |w: &[u8]| u64::from_le_bytes(w.try_into().unwrap_or_default());
                b.chunks_exact(24)
                    .map(|s| Span {
                        at: word(&s[..8]),
                        offset: word(&s[8..16]),
                        len: word(&s[16..]),
                    })
                    .collect()
            });
        Ok(Layout {
            path: path.to_path_buf(),
            header,
            spans,
        })
    }

    pub fn channels(&self) -> usize {
        usize::from(self.header.format.channels)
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
        self.header
            .read_frames(file, from, out, scratch)
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// The whole file, one `Vec` a channel.
    pub fn read_all(&self) -> Result<Vec<Vec<f32>>, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let mut file = File::open(&self.path).map_err(fail)?;
        self.header
            .read_range(&mut file, 0, usize::MAX)
            .map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for sample in stave_wav::Sample::ALL {
            let p = dir.join(format!("{sample:?}.wav"));
            let mut file = Vec::new();
            stave_wav::write(&mut file, 44_100, sample, &chans).unwrap();
            std::fs::write(&p, file).unwrap();
            let whole = stave_host::wav::read(&p).unwrap().channels;
            let l = Layout::open(&p).unwrap();
            assert_eq!(
                (l.channels(), l.header.frames, l.header.format.rate),
                (2, 1000, 44_100)
            );
            assert_eq!(l.header.format.sample, sample);
            assert_eq!(l.read_all().unwrap(), whole, "{sample:?}");
            let mut f = File::open(&p).unwrap();
            let (mut a, mut b) = (vec![9.0; 300], vec![9.0; 300]);
            l.read_into(&mut f, 850, &mut [&mut a, &mut b], &mut Vec::new())
                .unwrap();
            assert_eq!(&a[..150], &whole[0][850..]);
            assert_eq!(&b[..150], &whole[1][850..]);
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

    /// One kind of file and what every reader makes of it: the samples
    /// (interleaved), or `None` where the file is refused.
    struct Case {
        name: &'static str,
        file: Vec<u8>,
        samples: Option<Vec<f32>>,
    }

    fn cases() -> Vec<Case> {
        let both = |name, file, samples: Vec<f32>| Case {
            name,
            file,
            samples: Some(samples),
        };
        let neither = |name, file| Case {
            name,
            file,
            samples: None,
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
            // 24 valid bits sit at the top of a 32-bit container (where
            // the format puts them): the container read whole. (A reader
            // that took its low three bytes read noise.)
            both(
                "24 valid bits of 32, extensible",
                wide(1, 32, 24, integers(4, &left_justified)),
                scaled(24, &I24),
            ),
            // A 24-bit header with four-byte frames. (Read here three
            // bytes at a time, across the frames, it played as noise.)
            both(
                "24-bit in four-byte frames",
                riff(&[(b"fmt ", format(1, 24, 4)), (b"data", low_three.clone())]),
                scaled(24, &I24),
            ),
            both(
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
            both(
                "the format after the samples",
                riff(&[(b"data", integers(2, &I16)), (b"fmt ", format(1, 16, 2))]),
                sixteen.clone(),
            ),
            both(
                "an odd chunk first",
                riff(&[
                    (b"note", vec![1, 2, 3]),
                    (b"fmt ", format(1, 16, 2)),
                    (b"data", integers(2, &I16)),
                ]),
                sixteen.clone(),
            ),
            both(
                "a 20-byte format chunk",
                pcm16([format(1, 16, 2), vec![0; 4]].concat()),
                sixteen.clone(),
            ),
            both(
                "a data size never filled in",
                patched(pcm16(format(1, 16, 2)), data_size, &[0xFF; 4]),
                sixteen.clone(),
            ),
            both(
                "cut short",
                pcm16(format(1, 16, 2))[..44 + 8].to_vec(),
                sixteen[..4].to_vec(),
            ),
            both(
                "no frame size",
                patched(pcm16(format(1, 16, 2)), frame, &[0, 0]),
                sixteen.clone(),
            ),
            both(
                "a wrong byte rate",
                patched(pcm16(format(1, 16, 2)), byte_rate, &[1, 0, 0, 0]),
                sixteen,
            ),
            both(
                "64-bit float",
                plain(
                    3,
                    64,
                    F32.iter()
                        .flat_map(|v| f64::from(*v).to_le_bytes())
                        .collect(),
                ),
                F32.to_vec(),
            ),
            both(
                "20 bits in three bytes",
                plain(1, 20, integers(3, &I24.map(|v| v & !0xF))),
                scaled(24, &I24.map(|v| v & !0xF)),
            ),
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
        assert_eq!(
            (wide.channels(), wide.header.frames, wide.header.format.rate),
            (2, 3, 44_100)
        );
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

    /// Every reader of the workspace reads the same files to the same
    /// samples and refuses the same ones: the whole-file reader of the
    /// host tools, the capture folders' and the pieces read here are one
    /// parser and one conversion.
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
            let captured = bitdepth_capture::dataset::read_wav(&p)
                .ok()
                .map(|a| interleaved(a.channels));
            let pieces = Layout::open(&p)
                .and_then(|l| l.read_all())
                .ok()
                .map(interleaved);
            let shared = stave_wav::read(&mut std::io::Cursor::new(&case.file))
                .ok()
                .map(|a| interleaved(a.channels));
            assert_eq!(whole, case.samples, "{}: stave_host::wav::read", case.name);
            assert_eq!(captured, case.samples, "{}: read_wav", case.name);
            assert_eq!(pieces, case.samples, "{}: Layout", case.name);
            assert_eq!(shared, case.samples, "{}: stave_wav::read", case.name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
