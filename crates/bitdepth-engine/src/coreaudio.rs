//! The engine as a CoreAudio driver engine: what lets
//! `bitdepth_coreaudio::Driver<AudioEngine>` move it between streams.

use std::sync::Arc;

use bitdepth_coreaudio::{DriverEngine, IoContext, Stream};

use crate::{AudioEngine, ThreadHooks};

/// Most device channels passed to the engine each way; more are ignored
/// (inputs) or left silent (outputs).
const MAX_DEVICE_CHANNELS: usize = 64;

impl DriverEngine for AudioEngine {
    /// Reconfigure to the stream's rate and buffer size (blocks prepared
    /// up to at least `RENDER_BLOCK`, for renders), then move every
    /// worker into the stream's workgroup with its realtime policy.
    fn attach(&mut self, stream: &Stream) {
        self.reconfigure(
            stream.sample_rate(),
            (stream.buffer_frames() as usize).max(crate::RENDER_BLOCK),
        );
        self.rehook(ThreadHooks {
            on_worker_start: Arc::new(stream.worker_setup()),
        });
    }

    /// One `process` call over the cycle's device channels.
    fn render(&mut self, io: &mut IoContext) {
        use std::mem::MaybeUninit;
        let frames = io.frames();
        let (ins, mut outs) = io.split();
        let n_in = ins.channels().min(MAX_DEVICE_CHANNELS);
        let mut in_refs: [MaybeUninit<&[f32]>; MAX_DEVICE_CHANNELS] =
            [const { MaybeUninit::uninit() }; MAX_DEVICE_CHANNELS];
        for (c, slot) in in_refs[..n_in].iter_mut().enumerate() {
            slot.write(ins.channel(c));
        }
        let n_out = outs.channels().min(MAX_DEVICE_CHANNELS);
        let mut out_refs: [MaybeUninit<&mut [f32]>; MAX_DEVICE_CHANNELS] =
            [const { MaybeUninit::uninit() }; MAX_DEVICE_CHANNELS];
        for (slot, ch) in out_refs[..n_out].iter_mut().zip(outs.each_mut()) {
            slot.write(ch);
        }
        // SAFETY: `in_refs[..n_in]` and `out_refs[..n_out]` were initialized immediately above.
        let (in_slice, out_slice) = unsafe {
            (
                std::slice::from_raw_parts(in_refs.as_ptr().cast::<&[f32]>(), n_in),
                std::slice::from_raw_parts_mut(out_refs.as_mut_ptr().cast::<&mut [f32]>(), n_out),
            )
        };
        self.process(in_slice, out_slice, frames);
    }
}
