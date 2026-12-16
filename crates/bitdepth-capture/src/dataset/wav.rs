//! **WAV** files: 32-bit float out; float or integer PCM in. The format
//! is `stave_wav`'s; the files are opened here.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;

pub use stave_wav::Audio;

/// Write `channels` (equal lengths, at least one) as 32-bit float.
pub fn write(path: &Path, sample_rate: u32, channels: &[Vec<f32>]) -> Result<(), String> {
    let err = |e: stave_wav::Error| format!("{}: {e}", path.display());
    stave_wav::shape(channels).map_err(err)?;
    let mut file = BufWriter::new(File::create(path).map_err(|e| err(e.into()))?);
    stave_wav::write(&mut file, sample_rate, stave_wav::Sample::F32, channels).map_err(err)?;
    file.flush().map_err(|e| err(e.into()))
}

/// Read any float or integer PCM WAV, scaled to ±1.
pub fn read(path: &Path) -> Result<Audio, String> {
    let err = |e: stave_wav::Error| format!("{}: {e}", path.display());
    let mut file = BufReader::new(File::open(path).map_err(|e| err(e.into()))?);
    stave_wav::read(&mut file).map_err(err)
}
