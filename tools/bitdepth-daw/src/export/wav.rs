//! Writing renders as WAV files: 24-bit integer PCM or 32-bit float, any
//! channel count, at the session rate. 24-bit samples are rounded and
//! clipped to full scale; float samples are written as they are.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// A WAV sample format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Pcm24,
    Float32,
}

impl Format {
    fn bytes(self) -> u16 {
        match self {
            Format::Pcm24 => 3,
            Format::Float32 => 4,
        }
    }
}

/// A WAV being written a chunk at a time, its length known up front.
pub struct Writer {
    path: std::path::PathBuf,
    w: BufWriter<File>,
    format: Format,
    bytes: Vec<u8>,
}

impl Writer {
    /// Start `path`: `channels` channels of `frames` frames at `rate`.
    pub fn create(
        path: &Path,
        channels: u16,
        frames: u64,
        rate: u32,
        format: Format,
    ) -> Result<Writer, String> {
        let fail = |e: std::io::Error| format!("could not write {}: {e}", path.display());
        let ch = channels.max(1);
        let align = ch * format.bytes();
        let data = u32::try_from(frames * u64::from(align))
            .ok()
            .filter(|d| *d < u32::MAX - 64)
            .ok_or_else(|| format!("{}: too long for a WAV file (4 GB)", path.display()))?;
        let mut w = BufWriter::with_capacity(1 << 20, File::create(path).map_err(fail)?);
        let tag: u16 = match format {
            Format::Pcm24 => 1,
            Format::Float32 => 3,
        };
        let mut head = Vec::with_capacity(44);
        head.extend_from_slice(b"RIFF");
        head.extend_from_slice(&(36 + data).to_le_bytes());
        head.extend_from_slice(b"WAVEfmt ");
        head.extend_from_slice(&16u32.to_le_bytes());
        head.extend_from_slice(&tag.to_le_bytes());
        head.extend_from_slice(&ch.to_le_bytes());
        head.extend_from_slice(&rate.to_le_bytes());
        head.extend_from_slice(&(rate * u32::from(align)).to_le_bytes());
        head.extend_from_slice(&align.to_le_bytes());
        head.extend_from_slice(&(format.bytes() * 8).to_le_bytes());
        head.extend_from_slice(b"data");
        head.extend_from_slice(&data.to_le_bytes());
        w.write_all(&head).map_err(fail)?;
        Ok(Writer {
            path: path.to_path_buf(),
            w,
            format,
            bytes: Vec::new(),
        })
    }

    /// Append `channels` (equal lengths, one slice per channel), scaled by `gain`.
    pub fn put(&mut self, channels: &[&[f32]], gain: f32) -> Result<(), String> {
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        self.bytes.clear();
        for i in 0..frames {
            for c in channels {
                let x = c[i] * gain;
                match self.format {
                    Format::Pcm24 => {
                        let v = (f64::from(x).clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                        self.bytes.extend_from_slice(&v.to_le_bytes()[..3]);
                    }
                    Format::Float32 => self.bytes.extend_from_slice(&x.to_le_bytes()),
                }
            }
        }
        self.w
            .write_all(&self.bytes)
            .map_err(|e| format!("could not write {}: {e}", self.path.display()))
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.w
            .flush()
            .map_err(|e| format!("could not write {}: {e}", self.path.display()))
    }

    /// Finish with one more RIFF chunk `id` holding `body` after the samples.
    pub fn finish_with(mut self, id: &[u8; 4], body: &[u8]) -> Result<(), String> {
        use std::io::{Seek, SeekFrom};
        let fail = |e: std::io::Error| format!("could not write {}: {e}", self.path.display());
        let len = u32::try_from(body.len())
            .map_err(|_| format!("{}: chunk too large", self.path.display()))?;
        self.w
            .write_all(id)
            .and_then(|()| self.w.write_all(&len.to_le_bytes()))
            .and_then(|()| self.w.write_all(body))
            .map_err(fail)?;
        if len & 1 == 1 {
            self.w.write_all(&[0]).map_err(fail)?;
        }
        self.w.flush().map_err(fail)?;
        let f = self.w.get_mut();
        let end = f.seek(SeekFrom::End(0)).map_err(fail)?;
        let riff = u32::try_from(end - 8)
            .map_err(|_| format!("{}: too long for a WAV file (4 GB)", self.path.display()))?;
        f.seek(SeekFrom::Start(4))
            .and_then(|_| f.write_all(&riff.to_le_bytes()))
            .map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_formats_read_back() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let chans = vec![vec![0.0, 0.5, -0.25, 1.5], vec![-1.0, 0.125, 0.0, -2.0]];
        for (format, tol) in [(Format::Float32, 0.0), (Format::Pcm24, 1.0 / 8_388_607.0)] {
            let p = dir.join(format!("{format:?}.wav"));
            let mut w = Writer::create(&p, 2, 4, 48_000, format).unwrap();
            w.put(&[&chans[0][..2], &chans[1][..2]], 1.0).unwrap();
            w.put(&[&chans[0][2..], &chans[1][2..]], 1.0).unwrap();
            w.finish().unwrap();
            let a = stave_host::wav::read(&p).unwrap();
            assert_eq!(a.sample_rate, 48_000);
            for (got, want) in a.channels.iter().zip(&chans) {
                for (g, w) in got.iter().zip(want) {
                    let w = if format == Format::Pcm24 {
                        w.clamp(-1.0, 1.0)
                    } else {
                        *w
                    };
                    assert!((g - w).abs() <= tol * 1.01, "{format:?}: {g} vs {w}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The header is the plain 44 bytes, whatever the format: these are
    /// the bytes an export has always opened with.
    #[test]
    fn the_header_is_the_plain_44_bytes() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (format, tag, bytes) in [(Format::Float32, 3u16, 4u16), (Format::Pcm24, 1, 3)] {
            let p = dir.join(format!("{format:?}.wav"));
            let mut w = Writer::create(&p, 2, 3, 48_000, format).unwrap();
            w.put(&[&[0.0, 0.5, -0.5], &[1.0, -1.0, 0.25]], 1.0)
                .unwrap();
            w.finish().unwrap();
            let file = std::fs::read(&p).unwrap();
            let data = 3 * 2 * u32::from(bytes);
            let mut head = b"RIFF".to_vec();
            head.extend_from_slice(&(36 + data).to_le_bytes());
            head.extend_from_slice(b"WAVEfmt ");
            head.extend_from_slice(&16u32.to_le_bytes());
            head.extend_from_slice(&tag.to_le_bytes());
            head.extend_from_slice(&2u16.to_le_bytes());
            head.extend_from_slice(&48_000u32.to_le_bytes());
            head.extend_from_slice(&(48_000 * 2 * u32::from(bytes)).to_le_bytes());
            head.extend_from_slice(&(2 * bytes).to_le_bytes());
            head.extend_from_slice(&(8 * bytes).to_le_bytes());
            head.extend_from_slice(b"data");
            head.extend_from_slice(&data.to_le_bytes());
            assert_eq!(file[..44], head[..], "{format:?}");
            assert_eq!(file.len(), 44 + data as usize);
            let samples: Vec<u8> = match format {
                Format::Float32 => [0.0f32, 1.0, 0.5, -1.0, -0.5, 0.25]
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect(),
                Format::Pcm24 => [
                    0i32, 8_388_607, 4_194_304, -8_388_607, -4_194_304, 2_097_152,
                ]
                .iter()
                .flat_map(|v| v.to_le_bytes()[..3].to_vec())
                .collect(),
            };
            assert_eq!(file[44..], samples[..], "{format:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is written reads back to the bit through the reader the
    /// session plays files with: float samples as they are (beyond full
    /// scale too), 24-bit ones as the codes written over 2^23.
    #[test]
    fn what_is_written_reads_back_to_the_bit() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-trip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let chans = [
            vec![0.0, 0.5, -0.25, 1.5, 1.0e-7, f32::MIN_POSITIVE],
            vec![-1.0, 0.125, -0.0, -2.0, 0.999_999_9, -0.333_333_34],
        ];
        for format in [Format::Float32, Format::Pcm24] {
            let p = dir.join(format!("{format:?}.wav"));
            let mut w = Writer::create(&p, 2, 6, 48_000, format).unwrap();
            w.put(&[&chans[0][..4], &chans[1][..4]], 1.0).unwrap();
            w.put(&[&chans[0][4..], &chans[1][4..]], 1.0).unwrap();
            w.finish().unwrap();
            let read = crate::media::file::Layout::open(&p)
                .and_then(|l| l.read_all())
                .unwrap();
            let bits = |c: &[Vec<f32>]| -> Vec<Vec<u32>> {
                c.iter()
                    .map(|c| c.iter().map(|x| x.to_bits()).collect())
                    .collect()
            };
            let want: Vec<Vec<f32>> = match format {
                Format::Float32 => chans.to_vec(),
                Format::Pcm24 => chans
                    .iter()
                    .map(|c| {
                        c.iter()
                            .map(|x| {
                                let code = (f64::from(*x).clamp(-1.0, 1.0) * 8_388_607.0).round();
                                code as i32 as f32 / 8_388_608.0
                            })
                            .collect()
                    })
                    .collect(),
            };
            assert_eq!(bits(&read), bits(&want), "{format:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A float file from here and one from `stave_host::wav::write` hold
    /// the same samples under different headers: plain here, extensible
    /// (hound's choice for more than 16 bits) there.
    #[test]
    fn stave_hosts_writer_writes_the_same_samples() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-two-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let channels: Vec<Vec<f32>> = (0..2)
            .map(|c| {
                (0..500)
                    .map(|i| ((i * (c + 3)) as f32 * 0.01).sin() * 1.5)
                    .collect()
            })
            .collect();
        let (ours, theirs) = (dir.join("ours.wav"), dir.join("theirs.wav"));
        let mut w = Writer::create(&ours, 2, 500, 44_100, Format::Float32).unwrap();
        w.put(&[&channels[0], &channels[1]], 1.0).unwrap();
        w.finish().unwrap();
        let audio = stave_host::wav::Audio {
            sample_rate: 44_100,
            channels: channels.clone(),
        };
        stave_host::wav::write(&theirs, &audio).unwrap();
        assert_eq!(stave_host::wav::read(&ours).unwrap(), audio);
        assert_eq!(stave_host::wav::read(&theirs).unwrap(), audio);
        let (ours, theirs) = (
            std::fs::read(&ours).unwrap(),
            std::fs::read(&theirs).unwrap(),
        );
        assert_eq!(ours.len(), 44 + 500 * 8);
        assert_eq!(ours[44..], theirs[theirs.len() - 500 * 8..]);
        assert_eq!(theirs[20..22], 0xFFFEu16.to_le_bytes(), "extensible");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
