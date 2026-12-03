//! Clip pitch (Ableton's clip Transpose and Detune): a pitched clip plays
//! its file rendered once at that pitch, same length and timing, so the
//! audio thread only reads samples, as for any clip.
//!
//! The render is the phase vocoder from stave-dsp (Průša's phase-gradient
//! heap integration, [`stave_dsp::effects::pitch::pitch_shift`]), one
//! channel per thread at utility priority (efficiency cores on Apple
//! silicon), on a worker that renders one (file, pitch) at a time. The
//! result goes in the media library under [`key`] beside its file, and is
//! dropped once no clip plays it. Until it is ready the clip is silent:
//! never heard at the wrong pitch (renders run at many times real time,
//! so a few seconds for a long take).

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

use stave_dsp::effects::pitch::{pitch_shift, Reconstruction};
use stave_dsp::units::semitones;

use super::{from_channels, Media};

/// The library entry of `file` pitched by `cents`: the file itself when
/// unpitched. A pitched key carries a NUL, which no file name can.
pub fn key(file: &str, cents: i32) -> Cow<'_, str> {
    if cents == 0 {
        Cow::Borrowed(file)
    } else {
        Cow::Owned(format!("{file}\0{cents:+}c"))
    }
}

/// Whether a library key is a pitched render (not a file).
pub fn is_pitched(key: &str) -> bool {
    key.contains('\0')
}

/// `m` moved by `cents`, same length; channels render in parallel.
pub fn render(m: &Media, cents: i32) -> Arc<Media> {
    let shift = semitones(cents as f32 / 100.0);
    let rate = m.rate as f32;
    // The source whole, for the render only (a file that cannot be read renders silent).
    let source = m
        .audio
        .to_channels()
        .unwrap_or_else(|_| vec![vec![0.0; m.audio.frames() as usize]; m.audio.channels()]);
    let channels: Vec<Vec<f32>> = std::thread::scope(|scope| {
        let jobs: Vec<_> = source
            .iter()
            .map(|ch| {
                scope.spawn(move || {
                    background_priority();
                    pitch_shift(ch, rate, shift, Reconstruction::Prusa)
                })
            })
            .collect();
        jobs.into_iter()
            .zip(source.iter())
            .map(|(j, ch)| j.join().unwrap_or_else(|_| vec![0.0; ch.len()]))
            .collect()
    });
    from_channels(channels, m.rate)
}

/// Run this thread at utility priority: macOS keeps it off the cores the
/// audio and the window need.
fn background_priority() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
        }
        const QOS_CLASS_UTILITY: u32 = 0x11;
        // SAFETY: sets only the calling thread's scheduling class.
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
    }
}

/// A render to do: the source as it was asked for (a finished render of
/// a file since reloaded, or of another project's file, is dropped).
#[derive(Clone)]
pub struct Job {
    pub key: String,
    pub source: Arc<Media>,
    pub cents: i32,
}

/// A finished render.
pub struct Done {
    pub key: String,
    pub source: Arc<Media>,
    pub media: Arc<Media>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Queue {
    wanted: VecDeque<Job>,
    running: Option<String>,
    done: Vec<Done>,
    wake: Option<Wake>,
    started: bool,
}

/// The pitch worker: the studio says what it wants after every change;
/// the worker renders the first of it, then whatever is wanted then (a
/// Transpose drag through +1…+7 renders +1 and +7, not every step).
#[derive(Default)]
pub struct Renderer {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}

impl Renderer {
    /// Want exactly `jobs` (replacing what was wanted before); `wake` is
    /// called when one is done.
    pub fn want(&self, jobs: Vec<Job>, wake: Option<Wake>) {
        let (lock, cv) = &*self.shared;
        let mut q = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = q.running.clone();
        let done: Vec<String> = q.done.iter().map(|d| d.key.clone()).collect();
        q.wanted = jobs
            .into_iter()
            .filter(|j| Some(&j.key) != running.as_ref() && !done.contains(&j.key))
            .collect();
        q.wake = wake;
        if !q.wanted.is_empty() && !q.started {
            let shared = self.shared.clone();
            match std::thread::Builder::new()
                .name("bloom-clip-pitch".into())
                .spawn(move || work(&shared))
            {
                Ok(_) => q.started = true,
                Err(e) => eprintln!("could not start the clip pitch worker: {e}"),
            }
        }
        cv.notify_one();
    }

    /// Renders finished since the last call.
    pub fn take(&self) -> Vec<Done> {
        let mut q = self
            .shared
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut q.done)
    }
}

fn work(shared: &(Mutex<Queue>, Condvar)) {
    background_priority();
    let (lock, cv) = shared;
    loop {
        let job = {
            let mut q = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                if let Some(j) = q.wanted.pop_front() {
                    q.running = Some(j.key.clone());
                    break j;
                }
                q = cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let media = render(&job.source, job.cents);
        let wake = {
            let mut q = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.running = None;
            q.done.push(Done {
                key: job.key,
                source: job.source,
                media,
            });
            q.wake.clone()
        };
        if let Some(w) = wake {
            w();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sine(f: f64, seconds: f64, rate: u32) -> Arc<Media> {
        let n = (seconds * f64::from(rate)) as usize;
        let ch: Vec<f32> = (0..n)
            .map(|t| (0.5 * (std::f64::consts::TAU * f * t as f64 / f64::from(rate)).sin()) as f32)
            .collect();
        from_channels(vec![ch.clone(), ch], rate)
    }

    /// Zero crossings per second, upward, over the middle half.
    fn frequency(x: &[f32], rate: u32) -> f64 {
        let mid = &x[x.len() / 4..3 * x.len() / 4];
        let ups: Vec<usize> = mid
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0)
            .map(|(i, _)| i)
            .collect();
        let (a, b) = (ups[0], *ups.last().unwrap());
        (ups.len() - 1) as f64 / ((b - a) as f64 / f64::from(rate))
    }

    #[test]
    fn keys_leave_unpitched_files_alone() {
        assert_eq!(key("a.wav", 0), "a.wav");
        assert_eq!(key("a.wav", 350), "a.wav\0+350c");
        assert!(is_pitched(&key("a.wav", -5)) && !is_pitched("a.wav"));
    }

    #[test]
    fn a_render_moves_the_pitch_and_keeps_the_length() {
        let m = sine(440.0, 1.0, 48_000);
        let started = Instant::now();
        let up = render(&m, 1200);
        let took = started.elapsed().as_secs_f64();
        println!(
            "rendered 1 s of stereo +12 st in {took:.3} s ({:.0}x real time)",
            1.0 / took
        );
        assert_eq!(up.audio.channels(), 2);
        assert_eq!(
            up.audio.frames() as usize,
            m.audio.frames() as usize,
            "same length to the sample"
        );
        assert!((up.seconds - m.seconds).abs() < 0.001);
        let got = frequency(&up.audio.to_channels().unwrap()[1], 48_000);
        let off = 1200.0 * (got / 880.0).log2();
        assert!(off.abs() < 3.0, "{got:.2} Hz ({off:.2} cents from 880)");
    }

    /// `cargo test -p bitdepth-daw --release render_speed -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement: seconds of stereo audio rendered per second"]
    fn render_speed() {
        let m = sine(196.0, 20.0, 48_000);
        for cents in [300, -500, 1200, -1200, 15] {
            let started = Instant::now();
            let _ = render(&m, cents);
            let took = started.elapsed().as_secs_f64();
            println!(
                "{cents:+} cents: 20 s stereo in {took:.2} s = {:.0} s of audio per second",
                20.0 / took
            );
        }
    }

    #[test]
    fn the_worker_renders_what_is_wanted_and_wakes() {
        let r = Renderer::default();
        let m = sine(220.0, 0.25, 48_000);
        let woke = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woke.clone();
        let job = Job {
            key: key("s.wav", 700).into_owned(),
            source: m.clone(),
            cents: 700,
        };
        r.want(
            vec![job],
            Some(Arc::new(move || {
                w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut done = Vec::new();
        while done.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            done = r.take();
        }
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].key, "s.wav\0+700c");
        assert!(Arc::ptr_eq(&done[0].source, &m));
        assert_eq!(
            done[0].media.audio.frames() as usize,
            m.audio.frames() as usize
        );
        assert_eq!(woke.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
