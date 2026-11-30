//! The project's audio files, loaded once and shared: by the engine's
//! clip players (the samples) and by the window (the waveform peaks).
//! Several clips can play from one file (a split clip, a duplicate).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use stave_host::wav;

/// Samples per waveform peak.
pub const HOP: usize = 256;

/// One loaded audio file.
pub struct Media {
    /// One `Vec` per channel.
    pub data: Arc<[Vec<f32>]>,
    /// Largest magnitude of every `HOP` frames, across channels.
    pub peaks: Vec<f32>,
    pub rate: u32,
    pub seconds: f64,
}

impl Media {
    /// The peaks covering `from..from + len` seconds of the file.
    pub fn peaks_between(&self, from: f64, len: f64) -> &[f32] {
        let per_s = f64::from(self.rate) / HOP as f64;
        let a = ((from * per_s) as usize).min(self.peaks.len());
        let b = (((from + len) * per_s).ceil() as usize).clamp(a, self.peaks.len());
        &self.peaks[a..b]
    }
}

/// Every loaded file, by its name in the project folder.
pub type Library = HashMap<String, Arc<Media>>;

/// Load `file` from `dir`.
pub fn load(dir: &Path, file: &str) -> Result<Arc<Media>, String> {
    let a = wav::read(&dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
    Ok(from_channels(a.channels, a.sample_rate))
}

/// Decoded audio (one `Vec` per channel, at `rate` Hz) with its peaks.
pub fn from_channels(channels: Vec<Vec<f32>>, rate: u32) -> Arc<Media> {
    let n = channels.first().map_or(0, Vec::len);
    let peaks = (0..n.div_ceil(HOP))
        .map(|i| {
            let (s, e) = (i * HOP, ((i + 1) * HOP).min(n));
            channels.iter().flat_map(|c| c[s..e].iter()).fold(0.0f32, |m, x| m.max(x.abs()))
        })
        .collect();
    Arc::new(Media { seconds: n as f64 / f64::from(rate), rate, peaks, data: Arc::from(channels) })
}
