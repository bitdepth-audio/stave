//! The render stream's data callback: device block -> planar scratch ->
//! user callback -> device block. Runs on the host's stream thread, so
//! it allocates nothing, takes no locks and never waits, except in its
//! first block, where the thread asks for realtime priority.

use super::bridge::Reader;
use super::realtime;
use super::shared::Shared;
use crate::io_context::{IoContext, Timestamp};
use crate::planar::Planar;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

pub(crate) struct Render<F> {
    pub(crate) callback: F,
    pub(crate) shared: Arc<Shared>,
    /// Scratch of `block` frames per channel.
    pub(crate) input: Planar,
    pub(crate) output: Planar,
    /// The most frames the callback sees at once.
    pub(crate) block: usize,
    /// Where the input comes from (`None` for an output-only stream).
    pub(crate) reader: Option<Reader>,
    pub(crate) rate: f64,
    /// Frames rendered since the stream opened.
    pub(crate) position: u64,
    pub(crate) opened: Instant,
    /// The stream thread has asked for realtime priority.
    pub(crate) raised: bool,
}

impl<F: FnMut(&mut IoContext) + Send> Render<F> {
    /// Fill one device block. The host delivers whatever size it likes
    /// (WASAPI shared mode: its own period); the callback gets it in
    /// pieces of at most `block` frames.
    pub(crate) fn run<T>(&mut self, data: &mut [T], info: &cpal::OutputCallbackInfo)
    where
        T: cpal::SizedSample + cpal::FromSample<f32>,
    {
        let stamp = info.timestamp();
        let delay = stamp
            .playback
            .duration_since(&stamp.callback)
            .map_or(0.0, |d| d.as_secs_f64());
        self.fill(data, delay);
    }

    /// [`Self::run`] for a block the host says plays `delay` seconds
    /// from now.
    fn fill<T>(&mut self, data: &mut [T], delay: f64)
    where
        T: cpal::SizedSample + cpal::FromSample<f32>,
    {
        if data.is_empty() {
            return;
        }
        if !self.raised {
            self.raised = true;
            realtime::raise(0);
        }
        let began = Instant::now();
        let channels = self.output.channels();
        let shared = &*self.shared;
        shared
            .output
            .delivered(data.len() / channels, (delay * self.rate) as u32);
        let host_time = began.duration_since(self.opened).as_nanos() as u64;

        for piece in data.chunks_mut(self.block * channels) {
            let frames = piece.len() / channels;
            if shared.panicked.load(Ordering::Relaxed) || shared.is_lost() {
                piece.fill(T::EQUILIBRIUM);
                continue;
            }
            match &mut self.reader {
                Some(reader) => reader.read(&mut self.input, frames, shared),
                None => self.input.clear(frames),
            }
            self.output.clear(frames);
            let now = Timestamp {
                sample_time: self.position as f64,
                host_time,
            };
            let played = Timestamp {
                sample_time: now.sample_time + delay * self.rate,
                host_time: host_time + (delay * 1e9) as u64,
            };
            let mut ctx = IoContext::new(frames, &self.input, &mut self.output, now, now, played);
            let callback = &mut self.callback;
            if catch_unwind(AssertUnwindSafe(|| callback(&mut ctx))).is_err() {
                shared.panicked.store(true, Ordering::Relaxed);
                self.output.clear(frames);
            }
            let (planes, stride) = self.output.raw();
            for (f, frame) in piece.chunks_exact_mut(channels).enumerate() {
                for (ch, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample(planes[ch * stride + f]);
                }
            }
            self.position += frames as u64;
            shared.cycles.fetch_add(1, Ordering::Release);
        }

        let period = (data.len() / channels) as f64 / self.rate;
        if began.elapsed().as_secs_f64() > period {
            shared.overload();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render<F: FnMut(&mut IoContext) + Send>(block: usize, callback: F) -> Render<F> {
        Render {
            callback,
            shared: Arc::new(Shared::default()),
            input: Planar::new(0, block),
            output: Planar::new(2, block),
            block,
            reader: None,
            // Slow enough that no test block overruns its own duration.
            rate: 1.0,
            position: 0,
            opened: Instant::now(),
            raised: false,
        }
    }

    #[test]
    fn a_device_block_reaches_the_callback_in_pieces_of_at_most_a_block() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut next = 0.0;
        let mut r = render(4, move |io: &mut IoContext| {
            log.lock().unwrap().push(io.frames());
            for f in 0..io.frames() {
                next += 1.0;
                io.output(0)[f] = next;
                io.output(1)[f] = -next;
            }
        });
        let mut data = [9.0f32; 20];
        r.fill(&mut data, 0.0);
        assert_eq!(*seen.lock().unwrap(), [4, 4, 2]);
        let expected: Vec<f32> = (1..=10).flat_map(|n| [n as f32, -(n as f32)]).collect();
        assert_eq!(data.as_slice(), expected.as_slice());
        assert_eq!(r.shared.cycles.load(Ordering::Relaxed), 3);
        assert_eq!(r.shared.overloads.load(Ordering::Relaxed), 0);
        assert_eq!(r.position, 10);
    }

    /// Refused (a Linux session with no realtime limit) or not, the
    /// thread says what it got and the block is rendered.
    #[test]
    fn the_first_block_asks_for_realtime_priority_and_renders_whatever_the_answer() {
        let status = std::thread::spawn(|| {
            let mut r = render(4, |io: &mut IoContext| io.output(0).fill(0.5));
            assert_eq!(realtime::current_worker_status(), None);
            let mut data = [9.0f32; 8];
            r.fill(&mut data, 0.0);
            assert_eq!(data, [0.5, 0.0, 0.5, 0.0, 0.5, 0.0, 0.5, 0.0]);
            let status = realtime::current_worker_status().expect("the block asked");
            r.fill(&mut data, 0.0);
            assert_eq!(realtime::current_worker_status(), Some(status.clone()));
            assert_eq!(r.shared.cycles.load(Ordering::Relaxed), 2);
            status
        })
        .join()
        .unwrap();
        println!("the render thread's realtime priority: {:?}", status.policy);
        assert_eq!(status.index, 0);
    }

    #[test]
    fn integer_devices_get_converted_samples() {
        let mut r = render(4, |io: &mut IoContext| {
            io.output(0).fill(1.0);
            io.output(1).fill(-0.5);
        });
        let mut data = [7i16; 4];
        r.fill(&mut data, 0.0);
        assert_eq!(data, [i16::MAX, -(1 << 14), i16::MAX, -(1 << 14)]);
    }

    #[test]
    fn a_panicking_callback_is_silence_from_then_on() {
        let mut calls = 0;
        let mut r = render(2, move |io: &mut IoContext| {
            calls += 1;
            io.output(0).fill(1.0);
            assert!(calls < 2, "second call panics");
        });
        let mut data = [9.0f32; 12];
        r.fill(&mut data, 0.0);
        assert_eq!(data[..4], [1.0, 0.0, 1.0, 0.0]);
        assert_eq!(data[4..], [0.0; 8]);
        assert!(r.shared.panicked.load(Ordering::Relaxed));
        assert_eq!(r.shared.cycles.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_block_slower_than_its_own_duration_is_an_overload() {
        let mut r = render(4, |_: &mut IoContext| {
            std::thread::sleep(std::time::Duration::from_millis(5));
        });
        r.rate = 1_000_000.0;
        r.fill(&mut [0.0f32; 8], 0.0);
        assert_eq!(r.shared.overloads.load(Ordering::Relaxed), 1);
    }
}
