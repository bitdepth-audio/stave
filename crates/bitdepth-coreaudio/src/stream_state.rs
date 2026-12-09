//! What a stream's callback thread, its notification threads and its
//! owner share on every backend, and the one rule for when the user's
//! callback runs: until it panics or a device is lost, then never again.

use crate::device_event::EventQueue;
use crate::io_context::{IoContext, Timestamp};
use crate::planar::Planar;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A stream's counters and flags, all atomics.
#[derive(Default)]
pub(crate) struct StreamState {
    /// Callback invocations completed.
    pub(crate) cycles: AtomicU64,
    /// Dropouts, as the backend counts them.
    pub(crate) overloads: AtomicU64,
    /// Cycles larger than the scratch, played as silence (the hosts
    /// split a large block instead, so there it stays 0).
    pub(crate) oversize: AtomicU64,
    /// The callback panicked; output is silence from then on.
    pub(crate) panicked: AtomicBool,
    /// A device the stream depends on died; output is silence from then
    /// on and the callback is no longer called.
    pub(crate) lost: AtomicBool,
    /// Device events about this stream (loss, rate moves).
    pub(crate) events: EventQueue,
}

impl StreamState {
    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// The callback no longer runs (it panicked, or a device is lost):
    /// the backend plays silence for this cycle.
    pub(crate) fn silenced(&self) -> bool {
        self.panicked.load(Ordering::Relaxed) || self.is_lost()
    }

    /// Run `callback` for one cycle of `frames`: it reads `input` and
    /// finds `output` zeroed. If it panics the cycle is silence and so
    /// is every later one. Counts the cycle. On the callback thread, for
    /// a stream that is not [`Self::silenced`]: allocates nothing and
    /// takes no locks.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cycle<F: FnMut(&mut IoContext)>(
        &self,
        callback: &mut F,
        frames: usize,
        input: &Planar,
        output: &mut Planar,
        now: Timestamp,
        input_time: Timestamp,
        output_time: Timestamp,
    ) {
        output.clear(frames);
        let mut ctx = IoContext::new(frames, input, output, now, input_time, output_time);
        if catch_unwind(AssertUnwindSafe(|| callback(&mut ctx))).is_err() {
            self.panicked.store(true, Ordering::Relaxed);
            output.clear(frames);
        }
        self.cycles.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(state: &StreamState, callback: &mut impl FnMut(&mut IoContext), output: &mut Planar) {
        let t = Timestamp::default();
        state.cycle(callback, 2, &Planar::new(0, 2), output, t, t, t);
    }

    #[test]
    fn a_cycle_starts_from_silence_and_is_counted() {
        let state = StreamState::default();
        let mut output = Planar::new(2, 2);
        output.channel_mut(1, 2).fill(9.0);
        run(&state, &mut |io| io.output(0).fill(0.5), &mut output);
        assert_eq!(output.channel(0, 2), &[0.5, 0.5]);
        assert_eq!(output.channel(1, 2), &[0.0, 0.0]);
        assert_eq!(state.cycles.load(Ordering::Relaxed), 1);
        assert!(!state.silenced());
    }

    #[test]
    fn a_panic_is_a_silent_cycle_and_silences_the_stream() {
        let state = StreamState::default();
        let mut output = Planar::new(1, 2);
        let mut callback = |io: &mut IoContext| {
            io.output(0).fill(1.0);
            panic!("the callback panicked");
        };
        run(&state, &mut callback, &mut output);
        assert_eq!(output.channel(0, 2), &[0.0, 0.0]);
        assert_eq!(state.cycles.load(Ordering::Relaxed), 1);
        assert!(state.silenced());
    }

    #[test]
    fn a_lost_device_silences_the_stream() {
        let state = StreamState::default();
        state.lost.store(true, Ordering::Release);
        assert!(state.is_lost() && state.silenced());
    }
}
