//! `Vst3Processor` — a split VST3's real-time half. Each block's
//! [`ParamChange`]s become
//! `IParameterChanges` queues with their sample offsets and notes an
//! `IEventList`, both handed to the same `process()` call. Expression
//! (control changes, pitch bend, channel pressure) joins the parameter
//! queues through the plugin's `IMidiMapping`, cached at split: VST3's own
//! sample-accurate path, with no block splitting. Every queue and
//! buffer is reserved at split time; a change or note past capacity is
//! counted in [`HostStats`], never allocated for.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use stave_vst3_sys::{
    AudioBusBuffers, IAudioProcessorVtbl, ProcessContext, ProcessData, PROCESS_MODE_REALTIME,
    SAMPLE_SIZE_32,
};

use super::com::event_list::EventList;
use super::com::param_changes::ParamChanges;
use super::com::Com;
use super::core::Vst3Core;
use super::loaded::{HostStats, Io};
use super::midi_map::MidiMap;
use super::transport::Transport;
use crate::instance::{Layout, Tail};
use crate::realtime::{block_length, Block, Expression, ParamChange, Processor, Reported};

/// A split VST3's audio half (see the module).
pub struct Vst3Processor {
    pub(super) core: Arc<Vst3Core>,
    pub(super) layout: Layout,
    pub(super) io: Io,
    /// Enabled L/R pairs on a reconfigurable instrument, or zero after failed recovery.
    pub(super) stereo_buses: Option<Arc<AtomicUsize>>,
    pub(super) events: Box<EventList>,
    pub(super) changes: Box<ParamChanges>,
    /// The free-running context used when a block brings no transport.
    pub(super) transport: Transport,
    /// `ParamID` by param index.
    pub(super) ids: Arc<[u32]>,
    /// Controller → `ParamID`, from `IMidiMapping`.
    pub(super) midi: MidiMap,
    pub(super) reported: Arc<Reported>,
    pub(super) stats: HostStats,
}

// SAFETY: its raw pointers reference its own buffers and queues (moved
// with it), static vtables, and the plugin's heap objects in the shared
// core — never thread-local state. It is used by one thread at a time
// (`&mut` for `process`), the processing thread VST3 allows to move.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    /// What the host had to refuse so far, by cause.
    pub fn stats(&self) -> HostStats {
        self.stats
    }
}

impl Vst3Processor {
    /// Fill the parameter queues from the block's changes and its mapped
    /// expression, merged in frame order (a queue's points must rise).
    fn queue_changes(&mut self, params: &[ParamChange], expression: &[Expression], n: u32) {
        if !self.changes.is_empty() {
            self.changes.clear();
        }
        if params.is_empty() && expression.is_empty() {
            return;
        }
        let last = n - 1;
        let (mut i, mut j) = (0, 0);
        while i < params.len() || j < expression.len() {
            let take_param = match (params.get(i), expression.get(j)) {
                (Some(c), Some(x)) => c.frame <= x.frame,
                (Some(_), None) => true,
                _ => false,
            };
            let pushed = if take_param {
                let c = params[i];
                i += 1;
                let offset = c.frame.min(last) as i32;
                self.ids
                    .get(c.index as usize)
                    .is_some_and(|&id| self.changes.push(id, offset, c.value))
            } else {
                let x = expression[j];
                j += 1;
                let Some((id, value)) = self.midi.map(&x) else {
                    self.stats.unmapped_expression += 1;
                    continue;
                };
                self.changes.push(id, x.frame.min(last) as i32, value)
            };
            if !pushed {
                self.stats.dropped_param_changes += 1;
            }
        }
    }
}

impl Processor for Vst3Processor {
    fn layout(&self) -> Layout {
        let mut layout = self.layout;
        if let Some(buses) = &self.stereo_buses {
            layout.outputs = 2 * buses.load(Ordering::Acquire);
        }
        layout
    }

    fn latency(&self) -> u32 {
        self.reported.latency()
    }

    fn tail(&self) -> Tail {
        self.reported.tail()
    }

    fn uncarried_note_expression(&self) -> u64 {
        self.stats.uncarried_note_expression
    }

    /// `setProcessing(false)` then `setProcessing(true)`, on the
    /// processing thread as VST3 asks: the format's way to flush a
    /// plugin's state without reactivating it (latency cannot change).
    /// A refusal leaves the plugin as it was.
    fn reset(&mut self) {
        if self.core.set_processing(false).is_ok() {
            let _ = self.core.set_processing(true);
        }
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>) {
        let l = self.layout();
        let n = block_length(inputs, outputs, l.inputs, l.outputs, l.max_block);
        if n == 0 {
            return;
        }
        self.queue_changes(cx.params, cx.expression, n as u32);
        if !(cx.events.is_empty() && self.events.is_empty()) {
            let unsent = self.events.set(cx.events);
            self.stats.dropped_events += unsent.dropped as u64;
            self.stats.uncarried_note_expression += unsent.uncarried as u64;
        }
        for (c, scratch) in self.io.inputs.iter_mut().enumerate() {
            // Plugins may write their inputs; the caller's never are.
            match inputs.get(c) {
                Some(src) => scratch[..n].copy_from_slice(&src[..n]),
                None => scratch[..n].fill(0.0),
            }
        }
        for c in 0..l.outputs {
            self.io.out_ptrs[c] = match outputs.get_mut(c) {
                Some(out) => out.as_mut_ptr(),
                None => self.io.spare_outputs[c].as_mut_ptr(),
            };
        }
        let context = match cx.transport {
            Some(t) => self.transport.at(t),
            None => self.transport.next_block(n),
        };
        // SAFETY: every pointer in `io` was just set for `n` frames;
        // `context` is the transport's own, live.
        unsafe {
            call_process(
                &self.core.processor,
                &l,
                &mut self.io,
                &mut self.changes,
                &mut self.events,
                context,
                n,
            )
        };
        self.stats.blocks += 1;
    }
}

/// One `IAudioProcessor::process` over `frames` frames.
///
/// # Safety
/// `io`'s channel pointers are valid for `frames` frames (inputs
/// readable, outputs writable), `frames ≤ layout.max_block`, and
/// `context` is null or a live `ProcessContext`.
pub(super) unsafe fn call_process(
    processor: &Com<IAudioProcessorVtbl>,
    layout: &Layout,
    io: &mut Io,
    changes: &mut ParamChanges,
    events: &mut EventList,
    context: *mut ProcessContext,
    frames: usize,
) {
    let mut in_bus = AudioBusBuffers {
        num_channels: layout.inputs as i32,
        silence_flags: 0,
        channel_buffers_32: io.in_ptrs.as_mut_ptr(),
    };
    let bus_count = io.bind_output_buses(layout.outputs);
    let mut data = ProcessData {
        process_mode: PROCESS_MODE_REALTIME,
        symbolic_sample_size: SAMPLE_SIZE_32,
        num_samples: frames as i32,
        num_inputs: i32::from(layout.inputs > 0),
        num_outputs: bus_count as i32,
        inputs: if layout.inputs > 0 {
            &mut in_bus
        } else {
            std::ptr::null_mut()
        },
        outputs: if bus_count > 0 {
            io.out_buses.as_mut_ptr()
        } else {
            std::ptr::null_mut()
        },
        input_parameter_changes: if changes.is_empty() {
            std::ptr::null_mut()
        } else {
            changes.as_raw()
        },
        output_parameter_changes: std::ptr::null_mut(),
        input_events: events.as_raw(),
        output_events: std::ptr::null_mut(),
        process_context: context,
    };
    // SAFETY: every pointer in `data` is live for this call (the caller's
    // contract for the channels and context; the rest are ours).
    unsafe { (processor.vtbl().process)(processor.as_ptr(), &mut data) };
}
