//! The render stream's data callback: device block -> planar scratch ->
//! user callback -> device block. Runs on the host's stream thread, so
//! it allocates nothing, takes no locks and never waits, except in its
//! first block, where the thread asks for realtime priority.

use super::bridge::Reader;
use super::host_time::host_time_now;
use super::realtime;
use super::shared::Shared;
use crate::io_context::{IoContext, Timestamp};
use crate::planar::Planar;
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
        if let Some(reader) = &mut self.reader {
            reader.begin_block(data.len() / channels, shared);
        }
        let (block_time, block_position) = (host_time_now(), self.position);

        for piece in data.chunks_mut(self.block * channels) {
            let frames = piece.len() / channels;
            if shared.silenced() {
                piece.fill(T::EQUILIBRIUM);
                continue;
            }
            match &mut self.reader {
                Some(reader) => reader.read(&mut self.input, frames, shared),
                None => self.input.clear(frames),
            }
            // Each piece is stamped where it lies in the device block.
            let into_block = (self.position - block_position) as f64 / self.rate;
            let now = Timestamp {
                sample_time: self.position as f64,
                host_time: block_time + (into_block * 1e9) as u64,
            };
            let played = Timestamp {
                sample_time: now.sample_time + delay * self.rate,
                host_time: now.host_time + (delay * 1e9) as u64,
            };
            let (input, output) = (&self.input, &mut self.output);
            shared.cycle(&mut self.callback, frames, input, output, now, now, played);
            let (planes, stride) = self.output.raw();
            for (f, frame) in piece.chunks_exact_mut(channels).enumerate() {
                for (ch, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample(planes[ch * stride + f]);
                }
            }
            self.position += frames as u64;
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
    use std::sync::atomic::Ordering;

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

    #[test]
    fn each_piece_is_stamped_at_its_place_in_the_block_and_the_output_a_delay_later() {
        let stamps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = stamps.clone();
        let mut r = render(4, move |io: &mut IoContext| {
            log.lock()
                .unwrap()
                .push((io.now(), io.input_time(), io.output_time()));
        });
        r.rate = 1000.0;
        // Two device blocks of six frames, each played half a second on.
        let before = host_time_now();
        r.fill(&mut [0.0f32; 12], 0.5);
        let between = host_time_now();
        r.fill(&mut [0.0f32; 12], 0.5);
        let stamps = stamps.lock().unwrap();
        let positions: Vec<f64> = stamps.iter().map(|s| s.0.sample_time).collect();
        assert_eq!(positions, [0.0, 4.0, 6.0, 10.0]);
        for (now, input, output) in stamps.iter() {
            assert_eq!(input, now);
            assert_eq!(output.sample_time, now.sample_time + 500.0);
            assert_eq!(output.host_time, now.host_time + 500_000_000);
        }
        // The first piece is stamped when the block arrived, the second
        // four frames (4 ms) later.
        let block = |i: usize| (stamps[i].0.host_time, stamps[i + 1].0.host_time);
        let (first, second) = block(0);
        assert!(
            (before..=between).contains(&first),
            "{before} {first} {between}"
        );
        assert_eq!(second, first + 4_000_000);
        let (third, fourth) = block(2);
        assert!(third >= between);
        assert_eq!(fourth, third + 4_000_000);
    }

    /// WASAPI's shape: 8-frame device blocks both ways, 4 asked for.
    #[test]
    fn a_duplex_block_hears_the_bridge_from_its_first_piece_to_its_last() {
        let mut r = render(4, |io: &mut IoContext| {
            let (input, mut output) = io.split();
            output.channel(0).copy_from_slice(input.channel(0));
        });
        let (mut capture, reader) = crate::host::bridge::bridge(1, 4, 1.0, &r.shared);
        (r.reader, r.input) = (Some(reader), Planar::new(1, 4));
        let captured: Vec<f32> = (1..=24).map(|n| n as f32).collect();
        // Nothing captured yet: silence. Then two capture blocks wait
        // (a render block and the cushion), and the render callback
        // runs twice before the capture callback runs again.
        let mut heard = [9.0f32; 16];
        r.fill(&mut heard, 0.0);
        assert_eq!(heard, [0.0; 16]);
        capture.write(&captured[..8], 0.0);
        capture.write(&captured[8..16], 0.0);
        let mut left = Vec::new();
        for _ in 0..2 {
            r.fill(&mut heard, 0.0);
            left.extend(heard.iter().step_by(2).copied());
        }
        capture.write(&captured[16..], 0.0);
        r.fill(&mut heard, 0.0);
        left.extend(heard.iter().step_by(2).copied());
        assert_eq!(left, captured);
        assert_eq!(r.shared.overloads.load(Ordering::Relaxed), 0);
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
