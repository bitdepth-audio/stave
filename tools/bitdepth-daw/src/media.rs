//! The project's audio files, opened once and shared: by the engine's
//! clip players (the samples) and by the window (the waveform peaks).
//! Several clips can play from one file (a split clip, a duplicate).
//! A file's samples stay on disk and stream in as they play (see
//! [`stream`]); only audio made in the app (a pitched clip's render)
//! is held in memory.

pub mod file;
pub mod pitch;
pub mod stream;
pub mod waveform;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use waveform::Peaks;

pub use file::Span;
pub use stream::Audio;

/// Samples per waveform peak.
pub const HOP: usize = 256;

/// One loaded audio file.
pub struct Media {
    /// The samples.
    pub audio: Arc<Audio>,
    /// A sparse file's spans (a freeze that keeps only what is heard).
    pub spans: Option<Arc<[Span]>>,
    /// Largest magnitude of every `HOP` frames, across channels.
    pub peaks: std::sync::OnceLock<Peaks>,
    pub rate: u32,
    pub seconds: f64,
}

impl Media {
    /// Build an in-memory stereo/multichannel media item with precomputed waveform peaks.
    pub fn from_resident(channels: Vec<Vec<f32>>, rate: u32) -> Self {
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        let seconds = frames as f64 / f64::from(rate.max(1));
        let m = Self {
            audio: Audio::resident(channels),
            spans: None,
            peaks: Default::default(),
            rate,
            seconds,
        };
        if let Some(p) = Peaks::build(&m, &std::sync::atomic::AtomicBool::new(false)) {
            let _ = m.peaks.set(p);
        }
        m
    }

    pub fn peak_range(&self, from: f64, len: f64, count: usize) -> std::ops::Range<usize> {
        let per_s = f64::from(self.rate) / HOP as f64;
        let a = ((from * per_s) as usize).min(count);
        let b = (((from + len) * per_s).ceil() as usize).clamp(a, count);
        a..b
    }
}

/// Every loaded file, by its name in the project folder.
pub type Library = HashMap<String, Arc<Media>>;

/// Open `file` in `dir` (its header only: the samples stream as they play).
pub fn load(dir: &Path, file: &str) -> Result<Arc<Media>, String> {
    let layout = file::Layout::open(&dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
    let (rate, frames) = (layout.header.format.rate, layout.header.frames);
    let spans = layout.spans.clone().map(Arc::from);
    Ok(Arc::new(Media {
        seconds: frames as f64 / f64::from(rate),
        rate,
        peaks: Default::default(),
        audio: Audio::streamed(layout),
        spans,
    }))
}

/// Audio made in the app, held in memory. The arrangement requests display peaks as needed.
pub fn from_channels(channels: Vec<Vec<f32>>, rate: u32) -> Arc<Media> {
    let n = channels.first().map_or(0, Vec::len);
    Arc::new(Media {
        seconds: n as f64 / f64::from(rate),
        rate,
        peaks: Default::default(),
        audio: Audio::resident(channels),
        spans: None,
    })
}
