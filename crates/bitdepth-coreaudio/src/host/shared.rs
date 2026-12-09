//! What a stream's callbacks, its error callbacks and its owner share:
//! counters and flags, all atomics.

use crate::device_event::{DeviceEvent, EventQueue};
use crate::device_info::DeviceId;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// WASAPI's stream thread exits after reporting any error, so there one
/// error ends the stream. ALSA's keeps running (an xrun is an error it
/// recovers from), so there only a run of errors does.
const ERROR_ENDS_STREAM: bool = cfg!(windows);

/// This many errors in a row with no block delivered in between: the
/// device is gone (ALSA reports an unplugged device as an endless run of
/// errors, never as "not available").
const STALL_LIMIT: u32 = 32;

/// One direction's measurements, written by its callback.
#[derive(Default)]
pub(crate) struct Direction {
    /// The largest block the device delivered, frames.
    pub(crate) largest_block: AtomicU32,
    /// The largest delay the device reported between a block's callback
    /// and its samples at the converter, frames.
    pub(crate) delay: AtomicU32,
    /// Stream errors since the last delivered block.
    errors: AtomicU32,
}

impl Direction {
    /// A block of `frames` arrived, `delay` frames from the converter.
    pub(crate) fn delivered(&self, frames: usize, delay: u32) {
        self.largest_block
            .fetch_max(frames as u32, Ordering::Relaxed);
        self.delay.fetch_max(delay, Ordering::Relaxed);
        self.errors.store(0, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(crate) struct Shared {
    /// Callback invocations completed.
    pub(crate) cycles: AtomicU64,
    /// Dropouts: device blocks the callback took longer than their own
    /// duration to fill, bridge underruns and overruns, stream errors.
    pub(crate) overloads: AtomicU64,
    /// The callback panicked; output is silence from then on.
    pub(crate) panicked: AtomicBool,
    /// A device the stream depends on died; output is silence from then
    /// on and the callback is no longer called.
    pub(crate) lost: AtomicBool,
    pub(crate) events: EventQueue,
    pub(crate) input: Direction,
    pub(crate) output: Direction,
}

impl Shared {
    pub(crate) fn overload(&self) {
        self.overloads.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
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
