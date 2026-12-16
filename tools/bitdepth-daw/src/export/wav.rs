//! Writing renders as WAV files: 24-bit integer PCM or 32-bit float, any
//! channel count, at the session rate. The header and the samples'
//! conversion are `stave_wav`'s (24-bit samples rounded and clipped to
//! full scale, float samples written as they are); the file is written
//! here, a piece at a time.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use stave_wav::Sample;

/// A WAV sample format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Pcm24,
    Float32,
}

impl Format {
    fn sample(self) -> Sample {
        match self {
            Format::Pcm24 => Sample::I24,
            Format::Float32 => Sample::F32,
        }
    }
}

/// A WAV being written a chunk at a time, its length known up front.
pub struct Writer {
    path: std::path::PathBuf,
    w: BufWriter<File>,
    sample: Sample,
    /// The samples come to an odd number of bytes: a pad byte follows them.
    odd: bool,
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
        let format = stave_wav::Format {
            rate,
            channels: channels.max(1),
            sample: format.sample(),
        };
        let head = format
            .header(Some(frames))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut w = BufWriter::with_capacity(1 << 20, File::create(path).map_err(fail)?);
        w.write_all(&head).map_err(fail)?;
        Ok(Writer {
            path: path.to_path_buf(),
            w,
            sample: format.sample,
            odd: frames * format.frame_bytes() as u64 % 2 == 1,
            bytes: Vec::new(),
        })
    }

    /// Append `channels` (equal lengths, one slice per channel), scaled by `gain`.
    pub fn put(&mut self, channels: &[&[f32]], gain: f32) -> Result<(), String> {
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        self.bytes.clear();
        let interleaved = (0..frames).flat_map(|i| channels.iter().map(move |c| c[i] * gain));
        self.sample.encode(interleaved, &mut self.bytes);
        self.w
            .write_all(&self.bytes)
            .map_err(|e| format!("could not write {}: {e}", self.path.display()))
    }

    pub fn finish(mut self) -> Result<(), String> {
        // An odd run of samples is followed by a pad byte.
        self.w
            .write_all(&[0][..usize::from(self.odd)])
            .and_then(|()| self.w.flush())
            .map_err(|e| format!("could not write {}: {e}", self.path.display()))
    }

    /// Finish with one more RIFF chunk `id` holding `body` after the samples.
    pub fn finish_with(mut self, id: &[u8; 4], body: &[u8]) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("could not write {}: {e}", self.path.display());
        let len = u32::try_from(body.len())
            .map_err(|_| format!("{}: chunk too large", self.path.display()))?;
        self.w
            .write_all(&[0][..usize::from(self.odd)])
            .and_then(|()| self.w.write_all(id))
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
    /// the bytes an export has always opened with. A 24-bit sample is
    /// its code over 2^23, as it is read: −1.0 is the bottom code, and
    /// +1.0 clips to the top one.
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
                    0i32, 8_388_607, 4_194_304, -8_388_608, -4_194_304, 2_097_152,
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
    /// scale too), 24-bit ones as the codes written over 2^23. And what
    /// is read writes the same file again.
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
                                let code = (f64::from(*x) * 8_388_608.0).round();
                                code.clamp(-8_388_608.0, 8_388_607.0) as i32 as f32 / 8_388_608.0
                            })
                            .collect()
                    })
                    .collect(),
            };
            assert_eq!(bits(&read), bits(&want), "{format:?}");
            let again = dir.join(format!("{format:?}-again.wav"));
            let mut w = Writer::create(&again, 2, 6, 48_000, format).unwrap();
            w.put(&[&read[0], &read[1]], 1.0).unwrap();
            w.finish().unwrap();
            assert_eq!(std::fs::read(&again).unwrap(), std::fs::read(&p).unwrap());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A float file from here and one from `stave_host::wav::write` are
    /// the same file: one header and one conversion write both.
    #[test]
    fn stave_hosts_writer_writes_the_same_file() {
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
        let (ours, theirs) = (
            std::fs::read(&ours).unwrap(),
            std::fs::read(&theirs).unwrap(),
        );
        assert_eq!(ours.len(), 44 + 500 * 8);
        assert_eq!(ours, theirs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An odd run of samples (one 24-bit channel, an odd count) is padded
    /// to an even length, before the file's end and before a chunk that
    /// follows it.
    #[test]
    fn an_odd_run_of_samples_is_padded() {
        let dir = std::env::temp_dir().join(format!("bitdepth-wav-odd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("odd.wav");
        let take = [0.5f32, -0.5, 0.25];
        let mut w = Writer::create(&p, 1, 3, 48_000, Format::Pcm24).unwrap();
        w.put(&[&take], 1.0).unwrap();
        w.finish().unwrap();
        let file = std::fs::read(&p).unwrap();
        assert_eq!(file.len(), 44 + 9 + 1);
        assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes());
        let mut w = Writer::create(&p, 1, 3, 48_000, Format::Pcm24).unwrap();
        w.put(&[&take], 1.0).unwrap();
        w.finish_with(b"note", b"abc").unwrap();
        let file = std::fs::read(&p).unwrap();
        assert_eq!(file[44 + 10..], *b"note\x03\0\0\0abc\0");
        assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes());
        let layout = crate::media::file::Layout::open(&p).unwrap();
        assert_eq!(layout.read_all().unwrap(), [take]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
