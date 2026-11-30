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

/// Write `channels` (equal lengths) to `path` at `rate`.
pub fn write(path: &Path, channels: &[Vec<f32>], rate: u32, format: Format) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("could not write {}: {e}", path.display());
    let ch = channels.len().max(1) as u16;
    let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    let align = ch * format.bytes();
    let data = u32::try_from(frames as u64 * u64::from(align)).ok().filter(|d| *d < u32::MAX - 64).ok_or_else(|| format!("{}: too long for a WAV file (4 GB)", path.display()))?;
    let mut w = BufWriter::new(File::create(path).map_err(fail)?);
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
    for i in 0..frames {
        for c in channels {
            match format {
                Format::Pcm24 => {
                    let v = (f64::from(c[i]).clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                    w.write_all(&v.to_le_bytes()[..3]).map_err(fail)?;
                }
                Format::Float32 => w.write_all(&c[i].to_le_bytes()).map_err(fail)?,
            }
        }
    }
    w.flush().map_err(fail)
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
            write(&p, &chans, 48_000, format).unwrap();
            let a = stave_host::wav::read(&p).unwrap();
            assert_eq!(a.sample_rate, 48_000);
            for (got, want) in a.channels.iter().zip(&chans) {
                for (g, w) in got.iter().zip(want) {
                    let w = if format == Format::Pcm24 { w.clamp(-1.0, 1.0) } else { *w };
                    assert!((g - w).abs() <= tol * 1.01, "{format:?}: {g} vs {w}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
