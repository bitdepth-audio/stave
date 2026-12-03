//! **WAV** files: 32-bit float out; float or integer PCM in.

use std::path::Path;

/// A WAV file's channels and rate.
pub struct Audio {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

/// Write `channels` (equal lengths, at least one) as 32-bit float.
pub fn write(path: &Path, sample_rate: u32, channels: &[Vec<f32>]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: channels.len() as u16,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
    for t in 0..channels.first().map_or(0, Vec::len) {
        for c in channels {
            w.write_sample(c[t]).map_err(err)?;
        }
    }
    w.finalize().map_err(err)
}

/// Read any float or integer PCM WAV, scaled to ±1.
pub fn read(path: &Path) -> Result<Audio, String> {
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let mut r = hound::WavReader::open(path).map_err(err)?;
    let spec = r.spec();
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>().map_err(err)?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
                .map_err(err)?
        }
    };
    let n = usize::from(spec.channels.max(1));
    let channels = (0..n)
        .map(|c| interleaved.iter().skip(c).step_by(n).copied().collect())
        .collect();
    Ok(Audio {
        sample_rate: spec.sample_rate,
        channels,
    })
}
