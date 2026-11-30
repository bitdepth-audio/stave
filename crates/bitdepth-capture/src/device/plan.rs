//! **Plan** — the `bitdepth-capture-v1` signal at one sample rate.

use super::layout::{Content, TABLE};
use super::noise::Color;
use super::{bass, blip, guitar, noise, tones};
use crate::level;
use crate::segment::{Role, Segment};

/// The signal id written to `capture.json`.
pub const SIGNAL_ID: &str = "bitdepth-capture-v1";

/// One laid-out segment and what fills it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Part {
    pub segment: Segment,
    pub content: Content,
}

/// A planned device capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    sample_rate: u32,
    send_level_dbfs: f64,
    parts: Vec<Part>,
    len: usize,
    /// The longest round trip searched for, frames (default 1 s).
    pub max_latency_frames: usize,
    /// The largest disagreement between the start and end blips, frames,
    /// before the capture is refused as clock drift (default 1).
    pub max_drift_frames: f64,
}

impl Plan {
    /// Plan the signal at `sample_rate` (at least 32 kHz), peaking at
    /// 0 dBFS.
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        if sample_rate < 32_000 {
            return Err(format!(
                "device capture needs at least 32 kHz, got {sample_rate}"
            ));
        }
        let sr = f64::from(sample_rate);
        let mut start = 0;
        let parts = TABLE
            .iter()
            .map(|&(name, role, seconds, content)| {
                let len = (seconds * sr).round() as usize;
                let part = Part {
                    segment: Segment {
                        name: name.to_string(),
                        start,
                        len,
                        role,
                    },
                    content,
                };
                start += len;
                part
            })
            .collect();
        Ok(Self {
            sample_rate,
            send_level_dbfs: 0.0,
            parts,
            len: start,
            max_latency_frames: sample_rate as usize,
            max_drift_frames: 1.0,
        })
    }

    /// The same plan with every segment `dbfs` lower (or higher, up to 0):
    /// the loudest material peaks at `dbfs`.
    pub fn with_send_level(mut self, dbfs: f64) -> Result<Self, String> {
        if !(dbfs.is_finite() && dbfs <= 0.0) {
            return Err(format!(
                "send level {dbfs} dBFS must be finite and at most 0"
            ));
        }
        self.send_level_dbfs = dbfs;
        Ok(self)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The loudest material's peak, dBFS.
    pub fn send_level_dbfs(&self) -> f64 {
        self.send_level_dbfs
    }

    /// The signal's length, frames.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Never: the layout is fixed and non-empty.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn segments(&self) -> Vec<Segment> {
        self.parts.iter().map(|p| p.segment.clone()).collect()
    }

    /// The segment called `name`.
    pub fn segment(&self, name: &str) -> Option<&Segment> {
        self.parts
            .iter()
            .map(|p| &p.segment)
            .find(|s| s.name == name)
    }

    pub(super) fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// What to play: mono, `len()` frames, the same samples every time.
    pub fn signal(&self) -> Vec<f32> {
        let sr = f64::from(self.sample_rate);
        let gain = level::amplitude(self.send_level_dbfs) as f32;
        let mut out = Vec::with_capacity(self.len);
        for (i, part) in self.parts.iter().enumerate() {
            let seconds = part.segment.len as f64 / sr;
            let seed = 0xB17D_E97B ^ i as u64;
            let mut x = match part.content {
                Content::Silence => Vec::new(),
                Content::Blip => blip::samples(sr),
                Content::Sweeps => tones::sweeps(sr),
                Content::WhiteNoise => noise::bursts(sr, Color::White, seed),
                Content::PinkNoise => noise::bursts(sr, Color::Pink, seed),
                Content::Ramps => tones::ramps(sr),
                Content::Guitar(s) => guitar::guitar(sr, seconds, s),
                Content::Bass(s) => bass::bass(sr, seconds, s),
            };
            x.resize(part.segment.len, 0.0);
            out.extend(x.iter().map(|v| v * gain));
        }
        out
    }

    /// The validation share of the signal, 0 … 1.
    pub fn validation_fraction(&self) -> f64 {
        let v: usize = self
            .parts
            .iter()
            .filter(|p| p.segment.role == Role::Validation)
            .map(|p| p.segment.len)
            .sum();
        v as f64 / self.len as f64
    }
}
