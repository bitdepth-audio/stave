//! The IOProc: HAL buffers -> planar scratch -> user callback -> HAL
//! buffers. Runs on the device's realtime IO thread, so it performs no
//! allocation, takes no locks, and makes no syscalls beyond the HAL's own.

use super::ffi::hal::*;
use crate::device_event::EventQueue;
use crate::interleave::{deinterleave, interleave};
use crate::io_context::{IoContext, Timestamp};
use crate::planar::Planar;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Counters shared between the IO thread, the HAL's notification thread
/// and the [`Stream`](crate::Stream) owner.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) cycles: AtomicU64,
    pub(crate) overloads: AtomicU64,
    /// Cycles larger than the scratch (played as silence).
    pub(crate) oversize: AtomicU64,
    /// The callback panicked; output is silence from then on.
    pub(crate) panicked: AtomicBool,
    /// A device the stream depends on died; output is silence from then
    /// on and the callback is no longer called.
    pub(crate) lost: AtomicBool,
    /// Device events about this stream (loss, rate moves).
    pub(crate) events: EventQueue,
}

pub(crate) struct IoState<F> {
    pub(crate) callback: F,
    pub(crate) shared: Arc<Shared>,
    pub(crate) input: Planar,
    pub(crate) output: Planar,
    /// Global channel index of our first input / output channel.
    pub(crate) input_first: usize,
    pub(crate) output_first: usize,
}

/// The buffers of a HAL list, or empty for null.
///
/// # Safety
/// `abl` must be null or a valid `AudioBufferList` for `'a`.
unsafe fn buffers<'a>(abl: *const AudioBufferList) -> &'a [AudioBuffer] {
    if abl.is_null() {
        return &[];
    }
    // SAFETY: caller guarantees a valid list of `mNumberBuffers` buffers
    // laid out from `mBuffers`.
    unsafe {
        let n = (*abl).mNumberBuffers as usize;
        std::slice::from_raw_parts((&raw const (*abl).mBuffers).cast::<AudioBuffer>(), n)
    }
}

/// A buffer's samples as f32.
///
/// # Safety
/// `b.mData` must be null or point to `mDataByteSize` bytes of f32 data
/// that nothing else accesses for `'a`.
unsafe fn samples<'a>(b: &AudioBuffer) -> &'a mut [f32] {
    if b.mData.is_null() {
        return &mut [];
    }
    // SAFETY: caller guarantees the extent; the HAL aligns sample data.
    unsafe { std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) }
}

fn frames_in(list: &[AudioBuffer]) -> Option<usize> {
    let b = list.iter().find(|b| b.mNumberChannels > 0)?;
    Some(b.mDataByteSize as usize / (4 * b.mNumberChannels as usize))
}

fn stamp(t: *const AudioTimeStamp) -> Timestamp {
    if t.is_null() {
        return Timestamp::default();
    }
    // SAFETY: non-null timestamps from the HAL are valid for the call.
    let t = unsafe { &*t };
    Timestamp {
        sample_time: t.mSampleTime,
        host_time: t.mHostTime,
    }
}

/// # Safety
/// Called by the HAL only, with `client` the `IoState<F>` registered in
/// `AudioDeviceCreateIOProcID`, which stays alive and is touched by no
/// other thread until the IOProc is destroyed.
pub(crate) unsafe extern "C" fn io_proc<F: FnMut(&mut IoContext) + Send>(
    _device: AudioObjectID,
    now: *const AudioTimeStamp,
    input_data: *const AudioBufferList,
    input_time: *const AudioTimeStamp,
    output_data: *mut AudioBufferList,
    output_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: per this function's contract.
    let state = unsafe { &mut *client.cast::<IoState<F>>() };
    // SAFETY: the HAL passes valid (or null) lists for this cycle.
    let (ins, outs) = unsafe { (buffers(input_data), buffers(output_data)) };
    let Some(frames) = frames_in(outs).or_else(|| frames_in(ins)) else {
        return 0;
    };

    let shared = &*state.shared;
    let ok = frames <= state.output.capacity()
        && !shared.panicked.load(Ordering::Relaxed)
        && !shared.lost.load(Ordering::Acquire);
    if !ok {
        if frames > state.output.capacity() {
            shared.oversize.fetch_add(1, Ordering::Relaxed);
        }
        for b in outs {
            // SAFETY: output buffers are ours to write this cycle.
            unsafe { samples(b) }.fill(0.0);
        }
        return 0;
    }

    let mut first = 0;
    for b in ins {
        let n = b.mNumberChannels as usize;
        // SAFETY: input buffers are valid for reading this cycle.
        let src = unsafe { samples(b) };
        deinterleave(src, n, first, frames, &mut state.input, state.input_first);
        first += n;
    }
    // Zero only channels not written by `deinterleave`.
    let written_start = first.saturating_sub(state.input_first);
    if written_start < state.input.channels() {
        state
            .input
            .clear_range(written_start..state.input.channels(), frames);
    }
    if state.input_first > 0 {
        // Rare subdevice window: HAL indices before `input_first` left earlier channels untouched.
    }
    state.output.clear(frames);

    let mut ctx = IoContext::new(
        frames,
        &state.input,
        &mut state.output,
        stamp(now),
        stamp(input_time),
        stamp(output_time),
    );
    let callback = &mut state.callback;
    if catch_unwind(AssertUnwindSafe(|| callback(&mut ctx))).is_err() {
        shared.panicked.store(true, Ordering::Relaxed);
        state.output.clear(frames);
    }

    let mut first = 0;
    for b in outs {
        let n = b.mNumberChannels as usize;
        // SAFETY: output buffers are ours to write this cycle.
        let dst = unsafe { samples(b) };
        interleave(&state.output, state.output_first, dst, n, first, frames);
        first += n;
    }
    shared.cycles.fetch_add(1, Ordering::Release);
    0
}

/// Frees an `IoState<F>` behind a type-erased pointer.
///
/// # Safety
/// `p` must come from `Box::<IoState<F>>::into_raw` and not be used again.
pub(crate) unsafe fn drop_state<F>(p: *mut c_void) {
    // SAFETY: per contract.
    drop(unsafe { Box::from_raw(p.cast::<IoState<F>>()) });
}
