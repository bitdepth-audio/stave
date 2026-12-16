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
    /// up to at least `RENDER_BLOCK`, for renders), then make every
    /// worker realtime the stream's way (on macOS, in its workgroup).
    fn attach(&mut self, stream: &Stream) {
        self.reconfigure(
            stream.sample_rate(),
            (stream.buffer_frames() as usize).max(crate::RENDER_BLOCK),
        );
        self.rehook(ThreadHooks {
            on_worker_start: Arc::new(stream.worker_setup()),
        });
    }

    /// One `process_at` call over the cycle's device channels, at the
    /// cycle's output time.
    fn render(&mut self, io: &mut IoContext) {
        let frames = io.frames();
        let host = io.output_time().host_time;
        let (ins, mut outs) = io.split();
        let mut in_refs: [&[f32]; MAX_DEVICE_CHANNELS] = [&[]; MAX_DEVICE_CHANNELS];
        let n_in = ins.channels().min(MAX_DEVICE_CHANNELS);
        for (c, r) in in_refs[..n_in].iter_mut().enumerate() {
            *r = ins.channel(c);
        }
        // Every entry is a slice from the start (empty until written), so
        // a bus that yields fewer channels than it counts leaves the rest
        // empty and `process` skips them.
        let mut out_refs: [&mut [f32]; MAX_DEVICE_CHANNELS] =
            std::array::from_fn(|_| Default::default());
        let n_out = outs.channels().min(MAX_DEVICE_CHANNELS);
        for (r, ch) in out_refs[..n_out].iter_mut().zip(outs.each_mut()) {
            *r = ch;
        }
        self.process_at(&in_refs[..n_in], &mut out_refs[..n_out], frames, host);
    }
}
