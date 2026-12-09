//! Duplex without a duplex device: the capture stream's callback writes
//! into a ring and the render callback reads its input from it.
//!
//! The two streams have their own block sizes and, on different devices,
//! their own clocks; nothing resamples. The reader keeps a cushion of one
//! capture block in the ring. When the capture clock falls behind, the
//! ring runs dry: the callback gets silence and the reader waits for the
//! cushion again. When it runs ahead, the reader drops the surplus. Both
//! are counted as overloads.

use super::realtime;
use super::ring::{ring, Consumer, Producer};
use super::shared::Shared;
use crate::planar::Planar;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// The ring holds this many render blocks, and at least `MIN_FRAMES`.
const BLOCKS: usize = 8;
const MIN_FRAMES: usize = 16_384;
/// The reader drops down to the cushion once this many blocks beyond it
/// are waiting.
const SURPLUS_BLOCKS: usize = 4;

/// The capture callback's end.
pub(crate) struct Capture {
    ring: Producer,
    shared: Arc<Shared>,
    channels: usize,
    rate: f64,
    /// The stream thread has asked for realtime priority.
    raised: bool,
}

/// The render callback's end.
pub(crate) struct Reader {
    ring: Consumer,
    channels: usize,
    /// The cushion has been reached since the last time the ring ran dry.
    primed: bool,
}

/// A bridge for `channels` interleaved channels feeding render blocks of
/// up to `block` frames.
pub(crate) fn bridge(
    channels: usize,
    block: usize,
    rate: f64,
    shared: &Arc<Shared>,
) -> (Capture, Reader) {
    let frames = (block * BLOCKS).max(MIN_FRAMES);
    let (producer, consumer) = ring(frames * channels);
    let capture = Capture {
        ring: producer,
        shared: shared.clone(),
        channels,
        rate,
        raised: false,
    };
    let reader = Reader {
        ring: consumer,
        channels,
        primed: false,
    };
    (capture, reader)
}

impl Capture {
    /// The capture stream's data callback. A block the ring has no room
    /// for (the render side stopped reading) is dropped whole.
    pub(crate) fn run<T>(&mut self, data: &[T], info: &cpal::InputCallbackInfo)
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        let stamp = info.timestamp();
        let delay = stamp
            .callback
            .duration_since(&stamp.capture)
            .map_or(0.0, |d| d.as_secs_f64());
        self.write(data, delay);
    }

    /// [`Self::run`] for a block the host says was captured `delay`
    /// seconds ago.
    fn write<T>(&mut self, data: &[T], delay: f64)
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        if !self.raised {
            self.raised = true;
            realtime::raise(0);
        }
        self.shared
            .input
            .delivered(data.len() / self.channels, (delay * self.rate) as u32);
        if self.ring.free() < data.len() {
            self.shared.overload();
            return;
        }
        self.ring
            .push(data.iter().map(|&s| cpal::Sample::from_sample(s)));
    }
}

impl Reader {
    /// Fill `input`'s first `frames` from the ring, or with silence while
    /// the ring has too little.
    pub(crate) fn read(&mut self, input: &mut Planar, frames: usize, shared: &Shared) {
        let waiting = self.ring.len() / self.channels;
        let cushion = shared.input.largest_block.load(Ordering::Relaxed) as usize;
        let keep = frames + cushion;
        if !self.primed {
            if waiting < keep {
                input.clear(frames);
                return;
            }
            self.primed = true;
            self.ring.skip((waiting - keep) * self.channels);
        } else if waiting < frames {
            shared.overload();
            self.primed = false;
            input.clear(frames);
            return;
        } else if waiting > keep + SURPLUS_BLOCKS * cushion.max(frames) {
            shared.overload();
            self.ring.skip((waiting - keep) * self.channels);
        }
        let channels = self.channels;
        let (data, stride) = input.raw_mut();
        self.ring.pop(frames * channels, |i, sample| {
            data[(i % channels) * stride + i / channels] = sample;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `blocks` capture blocks of `frames` stereo frames whose left
    /// channel counts up from `*next`.
    fn feed(capture: &mut Capture, next: &mut u32, blocks: usize, frames: usize) {
        for _ in 0..blocks {
            let block: Vec<f32> = (0..frames)
                .flat_map(|f| [(*next + f as u32) as f32, -1.0])
                .collect();
            *next += frames as u32;
            capture.write(&block, 0.0);
        }
    }

    #[test]
    fn a_capture_block_is_measured_and_converted_into_the_ring() {
        let shared = Arc::new(Shared::default());
        let (mut capture, mut reader) = bridge(2, 4, 48_000.0, &shared);
        // Captured 10 ms before its callback.
        capture.write(&[-(1i16 << 14), 0, i16::MIN, 1 << 14], 0.01);
        assert_eq!(shared.input.largest_block.load(Ordering::Relaxed), 2);
        assert_eq!(shared.input.delay.load(Ordering::Relaxed), 480);
        let mut got = Vec::new();
        reader.ring.pop(4, |_, s| got.push(s));
        assert_eq!(got, [-0.5, 0.0, -1.0, 0.5]);
    }

    #[test]
    fn a_block_the_ring_has_no_room_for_is_dropped_whole_and_counted() {
        let shared = Arc::new(Shared::default());
        // Three channels in a power-of-two ring: a whole number of
        // frames never fills it exactly.
        let (mut capture, mut reader) = bridge(3, 4, 48_000.0, &shared);
        let room = capture.ring.free();
        assert_eq!(room % 3, 1);
        let frame = [1.0f32, 2.0, 3.0];
        for _ in 0..room / 3 {
            capture.write(&frame, 0.0);
        }
        assert_eq!((capture.ring.free(), reader.ring.len()), (1, room - 1));
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 0);
        // One sample of room: none of the next frame goes in.
        capture.write(&[7.0f32, 8.0, 9.0], 0.0);
        assert_eq!((capture.ring.free(), reader.ring.len()), (1, room - 1));
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 1);
        // So the channels are still in step once there is room again.
        reader.ring.skip(room - 4);
        capture.write(&[7.0f32, 8.0, 9.0], 0.0);
        let mut got = Vec::new();
        reader.ring.pop(6, |_, s| got.push(s));
        assert_eq!(got, [1.0, 2.0, 3.0, 7.0, 8.0, 9.0]);
    }

    #[test]
    fn waits_for_the_cushion_then_reads_in_order() {
        let shared = Arc::new(Shared::default());
        let (mut capture, mut reader) = bridge(2, 4, 48_000.0, &shared);
        let mut input = Planar::new(2, 4);
        let mut next = 0;
        feed(&mut capture, &mut next, 1, 4);
        // One capture block waiting: not yet a block plus the cushion.
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[0.0; 4]);
        feed(&mut capture, &mut next, 1, 4);
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[0.0, 1.0, 2.0, 3.0]);
        assert_eq!(input.channel(1, 4), &[-1.0; 4]);
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[4.0, 5.0, 6.0, 7.0]);
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_dry_ring_is_silence_and_one_overload_until_the_cushion_is_back() {
        let shared = Arc::new(Shared::default());
        let (mut capture, mut reader) = bridge(2, 4, 48_000.0, &shared);
        let mut input = Planar::new(2, 4);
        let mut next = 0;
        feed(&mut capture, &mut next, 2, 4);
        reader.read(&mut input, 4, &shared);
        reader.read(&mut input, 4, &shared);
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[0.0; 4]);
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 1);
        feed(&mut capture, &mut next, 1, 4);
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[0.0; 4]);
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 1);
        feed(&mut capture, &mut next, 1, 4);
        reader.read(&mut input, 4, &shared);
        assert_eq!(input.channel(0, 4), &[8.0, 9.0, 10.0, 11.0]);
    }

    #[test]
    fn a_surplus_is_dropped_down_to_the_cushion_and_counted() {
        let shared = Arc::new(Shared::default());
        let (mut capture, mut reader) = bridge(2, 4, 48_000.0, &shared);
        let mut input = Planar::new(2, 4);
        let mut next = 0;
        feed(&mut capture, &mut next, 2, 4);
        reader.read(&mut input, 4, &shared);
        // 4 waiting; 28 more is beyond block + cushion + 4 blocks.
        feed(&mut capture, &mut next, 7, 4);
        reader.read(&mut input, 4, &shared);
        assert_eq!(shared.overloads.load(Ordering::Relaxed), 1);
        // 32 were waiting; the newest 8 are kept and the first 4 of them read.
        assert_eq!(input.channel(0, 4), &[28.0, 29.0, 30.0, 31.0]);
    }
}
