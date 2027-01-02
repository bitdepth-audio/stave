//! `AuProcessor` — a split Audio Unit's real-time half.
//!
//! An Audio Unit v2 has no portable sample-offset parameter event:
//! `AudioUnitScheduleParameters` applies an immediate event at once in
//! every `AUBase` unit that does not opt into `CanScheduleParameters`
//! (Apple's own AUDelay does not), and `AudioUnitSetParameter`'s buffer
//! offset is a hint most units ignore. So the host slices the block: it
//! is pulled (`AudioUnitRender`) up to each change's frame, the parameter set
//! (`AudioUnitSetParameter`), and pulling resumes, so the change lands
//! on its frame in every unit. Slices are at least [`MIN_SLICE`] frames:
//! a change closer than that to the previous cut joins it (landing at
//! most `MIN_SLICE - 1` frames early), which bounds a block to
//! `max_block / MIN_SLICE + 1` pulls. Notes and expression (control
//! changes, pitch bend, channel pressure) go through
//! `MusicDeviceMIDIEvent` at their offset within their slice, or, to a
//! unit that asks for MIDI 2.0 (`AudioUnitMIDIProtocol`), through
//! `MusicDeviceMIDIEventList` as MIDI 2.0, per-note expression included.
//! Nothing is allocated.

use std::sync::Arc;

use crate::instance::{Layout, Tail};
use crate::realtime::{block_length, Block, MidiOut, ParamChange, ParamInfo, Processor, Reported};

use super::ffi::*;
use super::pull::{send_midi, Puller};
use super::unit::Unit;
use super::Feed;

/// The shortest slice a parameter change may cut, in frames.
pub const MIN_SLICE: usize = 16;

/// A split Audio Unit's audio half (see the module).
pub struct AuProcessor {
    pub(super) unit: Arc<Unit>,
    pub(super) layout: Layout,
    pub(super) takes_notes: bool,
    pub(super) feed: Box<Feed>,
    pub(super) out: Vec<Vec<f32>>,
    pub(super) sample_time: f64,
    /// Every param, by index: its AU id and range (for normalized → plain).
    pub(super) params: Arc<[ParamInfo]>,
    pub(super) reported: Arc<Reported>,
    /// The unit asked for MIDI 2.0: notes and per-note expression go
    /// as MIDI 2.0, whatever [`Processor::set_mpe`] asks.
    pub(super) midi2: bool,
    /// Notes as MIDI 1.0, MPE once the engine asks, or MIDI 2.0.
    pub(super) midi: MidiOut,
}

// SAFETY: its raw pointers are its own buffers (the feed the pull
// callback reads moves with it) and the unit, which has no thread
// affinity; one thread uses it at a time (`&mut` for `process`).
unsafe impl Send for AuProcessor {}

impl AuProcessor {
    /// Set the param a change names, now (between slices).
    fn apply(&self, c: &ParamChange) {
        let Some(p) = self.params.get(c.index as usize).filter(|p| !p.read_only) else {
            return;
        };
        // SAFETY: a live unit; a parameter it listed.
        unsafe {
            AudioUnitSetParameter(
                self.unit.0,
                p.id.0,
                kAudioUnitScope_Global,
                0,
                p.linear_plain(c.value) as f32,
                0,
            )
        };
    }
}

impl Processor for AuProcessor {
    fn layout(&self) -> Layout {
        self.layout
    }

    fn latency(&self) -> u32 {
        self.reported.latency()
    }

    fn tail(&self) -> Tail {
        self.reported.tail()
    }

    fn set_mpe(&mut self, mpe: Option<stave_core::mpe::EncoderConfig>) {
        if !self.midi2 {
            self.midi = MidiOut::new(mpe);
        }
    }

    fn uncarried_note_expression(&self) -> u64 {
        self.midi.uncarried
    }

    /// `AudioUnitReset` on the global scope.
    fn reset(&mut self) {
        // SAFETY: a live unit; no `process` call is in flight (`&mut self`).
        unsafe { AudioUnitReset(self.unit.0, kAudioUnitScope_Global, 0) };
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>) {
        let l = self.layout;
        let n = block_length(inputs, outputs, l.inputs, l.outputs, l.max_block);
        if n == 0 {
            return;
        }
        let mut changes = cx.params.iter().peekable();
        let mut start = 0;
        loop {
            while let Some(c) =
                changes.next_if(|c| n == 0 || (c.frame as usize) < start + MIN_SLICE)
            {
                self.apply(c);
            }
            if start >= n {
                break;
            }
            let end = changes.peek().map_or(n, |c| c.frame as usize).min(n);
            if self.takes_notes {
                send_midi(
                    self.unit.0,
                    &mut self.midi,
                    cx.events,
                    cx.expression,
                    start,
                    end - start,
                    end == n,
                );
            }
            Puller {
                unit: self.unit.0,
                feed: &mut self.feed,
                out: &mut self.out,
                sample_time: &mut self.sample_time,
            }
            .pull(inputs, outputs, start, end - start);
            start = end;
        }
    }
}
