//! The browser's preview player: click a file to hear it. It plays on
//! Main's outputs through its own small output stream on the running
//! device — beside the engine, not through it — at the preview level
//! times Main's fader, so muting Main mutes it too. It starts quiet
//! (−24 dB, in prefs) and fades in over a few milliseconds.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{mpsc, Arc};

#[cfg(not(target_arch = "wasm32"))]
use bitdepth_coreaudio::{Stream, StreamConfig};

use crate::projects::{decode, resample};
use crate::session::gain;
use crate::studio::Snapshot;

/// Fade-in, seconds (no click as a file starts mid-waveform).
const FADE: f64 = 0.005;

type Loaded = Result<Vec<Vec<f32>>, String>;

/// The sound being previewed, shared with the output callback.
struct Voice {
    channels: Vec<Vec<f32>>,
    /// The next frame to play.
    at: AtomicUsize,
    /// Linear gain (f32 bits).
    gain: AtomicU32,
    fade: usize,
    done: AtomicBool,
}

impl Voice {
    /// Add Main's `side` (0 left, 1 right) from frame `at` into `out`.
    /// Mono plays on both sides; more than two channels play their first two.
    fn render(&self, side: usize, at: usize, out: &mut [f32]) {
        let g = f32::from_bits(self.gain.load(Relaxed));
        let src = &self.channels[side.min(self.channels.len() - 1)];
        for (i, o) in out.iter_mut().enumerate() {
            let n = at + i;
            let ramp = if n < self.fade {
                n as f32 / self.fade as f32
            } else {
                1.0
            };
            *o += src.get(n).copied().unwrap_or(0.0) * g * ramp;
        }
    }

    /// Move on `frames` from `at`; past the end the voice is done.
    fn advance(&self, at: usize, frames: usize) {
        self.at.store(at + frames, Relaxed);
        if at + frames >= self.channels.first().map_or(0, Vec::len) {
            self.done.store(true, Relaxed);
        }
    }
}

#[derive(Default)]
enum PreviewState {
    #[default]
    Idle,
    Loading(mpsc::Receiver<Loaded>),
    Playing {
        voice: Arc<Voice>,
        #[cfg(not(target_arch = "wasm32"))]
        stream: Stream,
    },
}

impl PreviewState {
    /// The device the preview plays on went away: its stream is silent
    /// for good and the file will never end.
    fn lost(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let PreviewState::Playing { stream, .. } = self {
            return !stream.is_alive();
        }
        false
    }
}

#[derive(Default)]
pub struct Preview {
    /// The file playing, or loading to play.
    pub file: Option<PathBuf>,
    state: PreviewState,
}

impl Preview {
    /// Start previewing `path` (decoded and converted on its own thread).
    pub fn play(&mut self, path: &Path, s: &Snapshot) {
        self.stop();
        let rate = s.device.sample_rate.round() as u32;
        let (tx, rx) = mpsc::channel();
        let p = path.to_path_buf();
        std::thread::spawn(move || {
            let r = decode::decode(&p).map(|d| {
                d.channels
                    .iter()
                    .map(|c| resample::resample(c, d.rate, rate))
                    .collect()
            });
            let _ = tx.send(r);
        });
        self.file = Some(path.to_path_buf());
        self.state = PreviewState::Loading(rx);
    }

    pub fn stop(&mut self) {
        self.state = PreviewState::Idle;
        self.file = None;
    }

    /// Once a frame: start a loaded file, follow the level, and close the
    /// stream when the file ends or its device goes away. Returns an error to show.
    pub fn poll(&mut self, s: &Snapshot, level_db: f32) -> Option<String> {
        let level = gain(level_db) * gain(s.main_db);
        match &self.state {
            PreviewState::Playing { voice, .. } => {
                voice.gain.store(level.to_bits(), Relaxed);
                if voice.done.load(Relaxed) || self.state.lost() {
                    self.stop();
                }
                None
            }
            PreviewState::Loading(rx) => {
                let loaded = rx.try_recv().ok()?;
                self.state = PreviewState::Idle;
                let r = loaded.and_then(|channels| self.start(channels, s, level));
                if r.is_err() {
                    self.stop();
                }
                r.err()
            }
            PreviewState::Idle => None,
        }
    }

    fn start(&mut self, channels: Vec<Vec<f32>>, s: &Snapshot, level: f32) -> Result<(), String> {
        if channels.first().is_none_or(Vec::is_empty) {
            return Err("the file has no audio".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let device = bitdepth_coreaudio::devices()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|d| d.name == s.device.output && d.output_channels > 0)
                .ok_or("no audio device to preview on")?;
            let voice = Arc::new(Voice {
                channels,
                at: AtomicUsize::new(0),
                gain: AtomicU32::new(level.to_bits()),
                fade: (FADE * s.device.sample_rate) as usize,
                done: AtomicBool::new(false),
            });
            // Main's outputs: its first two channels (one, if Main is mono).
            let left = *s.io.main.first().ok_or("Main has no outputs")?;
            let right = s.io.main.get(1).copied().unwrap_or(left);
            let v = voice.clone();
            let config = StreamConfig {
                input: None,
                output: device.id,
                sample_rate: Some(s.device.sample_rate),
                buffer_frames: s.device.buffer_frames,
            };
            let stream = Stream::open(config, move |io| {
                let frames = io.frames();
                let at = v.at.load(Relaxed);
                let (_, mut outs) = io.split();
                for (c, out) in outs.each_mut().enumerate() {
                    if c == left {
                        v.render(0, at, out);
                    } else if c == right {
                        v.render(1, at, out);
                    }
                }
                v.advance(at, frames);
            })
            .map_err(|e| format!("could not start the preview: {e}"))?;
            self.state = PreviewState::Playing { voice, stream };
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (channels, s, level);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_plays_mono_on_both_sides_fades_in_and_ends() {
        let v = Voice {
            channels: vec![vec![1.0; 10]],
            at: AtomicUsize::new(0),
            gain: AtomicU32::new(0.5f32.to_bits()),
            fade: 4,
            done: AtomicBool::new(false),
        };
        let (mut l, mut r) = (vec![0.0; 6], vec![0.0; 6]);
        v.render(0, 0, &mut l);
        v.render(1, 0, &mut r);
        v.advance(0, 6);
        assert_eq!(l, [0.0, 0.125, 0.25, 0.375, 0.5, 0.5]);
        assert_eq!(l, r);
        assert!(!v.done.load(Relaxed));
        let mut l = vec![0.0; 6];
        v.render(0, 6, &mut l);
        v.advance(6, 6);
        assert_eq!(l, [0.5, 0.5, 0.5, 0.5, 0.0, 0.0]);
        assert!(v.done.load(Relaxed));
    }
}
