//! `ClapProcessor` — a CLAP plugin's real-time half: one
//! `clap_plugin.process` per block with the block's notes, parameter
//! changes and expression as sample-offset events (no block splitting), the engine's
//! worker pool lent to the plugin's `thread-pool` requests for the call,
//! and the calling thread holding CLAP's audio role throughout.

use std::sync::Arc;

use clack_extensions::params::PluginParams;
use clack_extensions::tail::{PluginTail, TailLength};
use clack_host::events::event_types::{ParamValueEvent, TransportEvent, TransportFlags};
use clack_host::events::EventFlags;
use clack_host::prelude::*;
use clack_host::utils::{BeatTime, Cookie, SecondsTime};

use super::audio_io::AudioIo;
use super::events::EventQueue;
use super::host::{Flags, StaveClapHost};
use super::thread_role::AudioScope;
use crate::instance::{Layout, Tail};
use crate::realtime::{block_length, Block, ParamInfo, Processor, Reported, TransportInfo};

/// A CLAP plugin's audio half (see the module).
pub struct ClapProcessor {
    pub(super) processor: StartedPluginAudioProcessor<StaveClapHost>,
    pub(super) layout: Layout,
    pub(super) io: AudioIo,
    pub(super) events: EventQueue,
    pub(super) ids: Arc<[Option<ClapId>]>,
    pub(super) params: Arc<[ParamInfo]>,
    pub(super) params_ext: Option<PluginParams>,
    pub(super) tail_ext: Option<PluginTail>,
    pub(super) reported: Arc<Reported>,
    /// Frames processed since activation (CLAP `steady_time`).
    pub(super) steady: u64,
    pub(super) stats: ClapStats,
}

/// What the host had to refuse or saw fail, by cause.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ClapStats {
    pub blocks: u64,
    /// Notes and changes past the event list's room, or naming no param.
    pub dropped_events: u64,
    /// `process` calls the plugin failed (their output is silence).
    pub failed_blocks: u64,
    /// Per-note expression a MIDI-only plugin could not be sent.
    pub uncarried_note_expression: u64,
}

impl ClapProcessor {
    pub fn stats(&self) -> ClapStats {
        ClapStats {
            uncarried_note_expression: self.events.uncarried(),
            ..self.stats
        }
    }

    /// The plugin's tail, re-read (an audio-thread call) when it said it
    /// changed.
    fn refresh_tail(&mut self) {
        if !self
            .processor
            .access_shared_handler(|s| Flags::take(&s.flags.tail))
        {
            return;
        }
        let Some(ext) = self.tail_ext else { return };
        let tail = match ext.get(&self.processor.plugin_handle()) {
            TailLength::Infinite => Tail::Infinite,
            TailLength::Finite(n) => Tail::Samples(n),
        };
        if self.reported.set_tail(tail) {
            self.processor.access_shared_handler(|s| {
                s.flags
                    .tail_notice
                    .store(true, std::sync::atomic::Ordering::Release)
            });
        }
    }

    /// Apply one param change now, outside `process` (`params.flush`, an
    /// audio-thread call while active): the offline instance's write path.
    pub(super) fn flush(&mut self, index: u32, normalized: f64) -> bool {
        let (Some(ext), Some(Some(id)), Some(p)) = (
            self.params_ext,
            self.ids.get(index as usize),
            self.params.get(index as usize),
        ) else {
            return false;
        };
        let _audio = AudioScope::enter();
        let mut one = EventBuffer::with_capacity(1);
        one.push(&ParamValueEvent::new(
            0,
            *id,
            Pckn::match_all(),
            p.linear_plain(normalized),
            Cookie::empty(),
        ));
        ext.flush_active(
            &mut self.processor.plugin_handle(),
            &one.as_input(),
            &mut OutputEvents::void(),
        );
        true
    }
}

impl ClapProcessor {
    /// One `process` call over frames `start..start + n` (`n ≤ max_block`)
    /// of the caller's channels; `cx`'s frames are relative to `start`.
    pub(super) fn run_block(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        start: usize,
        n: usize,
        cx: &Block<'_>,
    ) {
        if n == 0 {
            return;
        }
        let _audio = AudioScope::enter();
        self.refresh_tail();
        self.events.set_harmony(cx.harmony);
        let dropped = self.events.fill(
            cx.events,
            cx.params,
            cx.expression,
            &self.ids,
            &self.params,
            n as u32,
        );
        self.stats.dropped_events += u64::from(dropped);
        let transport = cx
            .transport
            .map(|t| transport_event(t, self.layout.sample_rate));
        // SAFETY: cleared by `end_process` below, inside `cx`'s borrow.
        self.processor
            .access_handler_mut(|h| unsafe { h.begin_process(cx.pool) });
        let steady = self.steady;
        let (processor, events) = (&mut self.processor, &self.events);
        let result = self.io.run(inputs, outputs, start, n, |ins, outs| {
            processor.process(
                ins,
                outs,
                &events.input(),
                &mut OutputEvents::void(),
                Some(steady),
                transport.as_ref(),
            )
        });
        self.processor.access_handler_mut(|h| h.end_process());
        self.steady += n as u64;
        self.stats.blocks += 1;
        if result.is_err() {
            self.stats.failed_blocks += 1;
            AudioIo::silence(outputs, start, n);
        }
    }
}

/// `t` as CLAP's transport event (at frame 0 of the block).
fn transport_event(t: &TransportInfo, sample_rate: f64) -> TransportEvent {
    let mut flags = TransportFlags::HAS_TEMPO
        | TransportFlags::HAS_BEATS_TIMELINE
        | TransportFlags::HAS_SECONDS_TIMELINE
        | TransportFlags::HAS_TIME_SIGNATURE;
    if t.playing {
        flags |= TransportFlags::IS_PLAYING;
    }
    TransportEvent {
        header: EventHeader::new_core(0, EventFlags::empty()),
        flags,
        song_pos_beats: BeatTime::from_float(t.position_beats),
        song_pos_seconds: SecondsTime::from_float(t.position_frames as f64 / sample_rate),
        tempo: t.tempo_bpm,
        tempo_inc: 0.0,
        loop_start_beats: BeatTime::from_int(0),
        loop_end_beats: BeatTime::from_int(0),
        loop_start_seconds: SecondsTime::from_int(0),
        loop_end_seconds: SecondsTime::from_int(0),
        bar_start: BeatTime::from_float(t.bar_start_beats),
        bar_number: t.bar_number,
        time_signature_numerator: t.time_sig.0,
        time_signature_denominator: t.time_sig.1,
    }
}

impl Processor for ClapProcessor {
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
        self.events.set_mpe(mpe);
    }

    fn uncarried_note_expression(&self) -> u64 {
        self.events.uncarried()
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>) {
        let l = self.layout;
        let n = block_length(inputs, outputs, l.inputs, l.outputs, l.max_block);
        self.run_block(inputs, outputs, 0, n, cx);
    }

    /// `clap_plugin.reset`: an audio-thread call while processing.
    fn reset(&mut self) {
        let _audio = AudioScope::enter();
        self.processor.reset();
    }
}
