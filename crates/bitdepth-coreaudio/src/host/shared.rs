//! What a stream's callbacks, its error callbacks and its owner share:
//! the state every backend's stream has, and each direction's
//! measurements. All atomics.

use crate::device_event::DeviceEvent;
use crate::device_info::DeviceId;
use crate::stream_state::StreamState;
use std::sync::atomic::{AtomicU32, Ordering};

/// WASAPI's stream thread exits after reporting any error, so there one
/// error ends the stream. ALSA's keeps running (an xrun is an error it
/// recovers from), so there only a run of errors does.
const ERROR_ENDS_STREAM: bool = cfg!(windows);

/// This many errors in a row with no block delivered in between: the
/// device is gone (ALSA reports an unplugged device as an endless run of
/// errors, never as "not available").
const STALL_LIMIT: u32 = 32;

/// One direction's measurements, written by its callback. The first
/// block's are kept for the life of the stream: its latency is measured
/// once, so it is the same number whenever it is asked for.
#[derive(Default)]
pub(crate) struct Direction {
    /// The first block the device delivered, frames (0 until it has).
    block: AtomicU32,
    /// The delay the device reported between that block's callback and
    /// its samples at the converter, frames.
    delay: AtomicU32,
    /// Stream errors since the last delivered block.
    errors: AtomicU32,
}

impl Direction {
    /// A block of `frames` arrived, `delay` frames from the converter.
    /// Called by the direction's one callback thread.
    pub(crate) fn delivered(&self, frames: usize, delay: u32) {
        if frames > 0 && self.block.load(Ordering::Relaxed) == 0 {
            self.delay.store(delay, Ordering::Relaxed);
            self.block.store(frames as u32, Ordering::Release);
        }
        self.errors.store(0, Ordering::Relaxed);
    }

    /// The first block's frames and delay, once it has been delivered.
    pub(crate) fn first_block(&self) -> Option<(u32, u32)> {
        match self.block.load(Ordering::Acquire) {
            0 => None,
            block => Some((block, self.delay.load(Ordering::Relaxed))),
        }
    }
}

/// The stream's state (its overloads count device blocks the callback
/// took longer than their own duration to fill, bridge underruns and
/// overruns, and stream errors) and what each direction measured.
#[derive(Default)]
pub(crate) struct Shared {
    state: StreamState,
    pub(crate) input: Direction,
    pub(crate) output: Direction,
}

impl std::ops::Deref for Shared {
    type Target = StreamState;

    fn deref(&self) -> &StreamState {
        &self.state
    }
}

impl Shared {
    pub(crate) fn overload(&self) {
        self.overloads.fetch_add(1, Ordering::Relaxed);
    }

    /// The stream on `device` reported `error` (from its stream thread).
    pub(crate) fn stream_error(&self, device: DeviceId, input: bool, error: &cpal::StreamError) {
        let fatal = match error {
            cpal::StreamError::DeviceNotAvailable => true,
            cpal::StreamError::BackendSpecific { .. } => {
                self.overload();
                let direction = if input { &self.input } else { &self.output };
                let run = direction.errors.fetch_add(1, Ordering::Relaxed) + 1;
                ERROR_ENDS_STREAM || run >= STALL_LIMIT
            }
        };
        if fatal && !self.lost.swap(true, Ordering::AcqRel) {
            self.events.push(DeviceEvent::DeviceLost(device));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend_error() -> cpal::StreamError {
        cpal::StreamError::BackendSpecific {
            err: cpal::BackendSpecificError {
                description: "xrun".into(),
            },
        }
    }

    #[test]
    fn a_direction_keeps_what_its_first_block_measured() {
        let d = Direction::default();
        assert_eq!(d.first_block(), None);
        d.delivered(0, 7);
        assert_eq!(d.first_block(), None);
        d.delivered(480, 600);
        d.delivered(960, 1_500);
        d.delivered(240, 0);
        assert_eq!(d.first_block(), Some((480, 600)));
    }

    #[test]
    fn a_vanished_device_is_lost_once() {
        let s = Shared::default();
        let gone = cpal::StreamError::DeviceNotAvailable;
        s.stream_error(DeviceId(3), false, &gone);
        s.stream_error(DeviceId(3), false, &gone);
        assert!(s.is_lost());
        assert_eq!(s.events.pop(), Some(DeviceEvent::DeviceLost(DeviceId(3))));
        assert_eq!(s.events.pop(), None);
    }

    #[test]
    fn errors_count_as_overloads_and_a_run_of_them_loses_the_device() {
        let s = Shared::default();
        s.stream_error(DeviceId(1), true, &backend_error());
        assert_eq!(s.overloads.load(Ordering::Relaxed), 1);
        assert_eq!(s.is_lost(), ERROR_ENDS_STREAM);
        if !ERROR_ENDS_STREAM {
            // A delivered block ends the run.
            for _ in 0..STALL_LIMIT - 2 {
                s.stream_error(DeviceId(1), true, &backend_error());
            }
            s.input.delivered(64, 0);
            s.stream_error(DeviceId(1), true, &backend_error());
            assert!(!s.is_lost());
            for _ in 0..STALL_LIMIT {
                s.stream_error(DeviceId(1), true, &backend_error());
            }
            assert!(s.is_lost());
        }
    }
}
