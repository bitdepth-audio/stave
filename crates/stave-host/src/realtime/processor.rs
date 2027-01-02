//! The audio half of a split plugin.

use crate::instance::{Layout, Tail};

use super::Block;

/// A plugin's real-time half: it processes blocks and answers what the
/// engine's graph needs to schedule it, and nothing else.
///
/// `Send`, so an engine may run it on any worker thread, one at a time
/// (VST3's processing thread and CLAP's audio-thread role are both
/// "whichever thread calls `process`"). Every method is real-time safe:
/// no allocation, no locks, no main-thread calls.
///
/// Drop it on the main thread (send it back from the audio thread):
/// when it is the last half alive, dropping it tears the plugin down.
pub trait Processor: Send {
    /// The fixed shape it was set up with.
    fn layout(&self) -> Layout;

    /// Processing latency in frames, as last reported to the main thread
    /// ([`Controller::poll`](super::Controller::poll) refreshes it).
    fn latency(&self) -> u32;

    fn tail(&self) -> Tail;

    /// One block of `n ≤ layout().max_block` frames: `inputs` holds
    /// `layout().inputs` channels and `outputs` `layout().outputs`, each
    /// `n` long (a shorter channel shortens the block; output past it is
    /// silenced). `cx` carries the block's notes and parameter changes
    /// at their frames, and is valid for this call only.
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>);

    /// Return to the state a fresh instance starts in (voices, delay
    /// lines, LFOs, envelopes), keeping parameters, latency and
    /// activation, so the next block plays as if it were the first: what
    /// what a host calls before an offline export's first block. Each format's own
    /// reset: CLAP `clap_plugin.reset`, VST3 a `setProcessing` off/on
    /// cycle, Audio Unit `AudioUnitReset`, a stage's `reset`. The default
    /// does nothing.
    fn reset(&mut self) {}

    /// Send per-note expression to a plugin that takes only MIDI 1.0 as
    /// MPE, its zone set up by `mpe` (sent before the next event); `None`
    /// (the default) sends notes on their own channels and counts the
    /// expression it cannot carry. Plugins with per-note input of their
    /// own (CLAP note expressions, VST3 note expression) ignore it. Set
    /// it between notes: a note sounding across the switch is not
    /// released through the other path.
    fn set_mpe(&mut self, _mpe: Option<stave_core::mpe::EncoderConfig>) {}

    /// Per-note expression this plugin could not be sent so far (it
    /// declares no per-note input, or MPE cannot carry the kind), as the
    /// format counts it; a host reports it rather than letting it
    /// flatten silently. [`set_mpe`](Self::set_mpe) may restart the count.
    fn uncarried_note_expression(&self) -> u64 {
        0
    }
}

impl<P: Processor + ?Sized> Processor for Box<P> {
    fn layout(&self) -> Layout {
        (**self).layout()
    }
    fn latency(&self) -> u32 {
        (**self).latency()
    }
    fn tail(&self) -> Tail {
        (**self).tail()
    }
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>) {
        (**self).process(inputs, outputs, cx)
    }
    fn reset(&mut self) {
        (**self).reset()
    }
    fn set_mpe(&mut self, mpe: Option<stave_core::mpe::EncoderConfig>) {
        (**self).set_mpe(mpe)
    }
    fn uncarried_note_expression(&self) -> u64 {
        (**self).uncarried_note_expression()
    }
}

/// The frames a block may run: the shortest channel the processor reads
/// or writes (the first `n_in` inputs and `n_out` outputs), capped at
/// `max_block`; output past it is silenced. 0 when there are none.
pub(crate) fn block_length(
    inputs: &[&[f32]],
    outputs: &mut [&mut [f32]],
    n_in: usize,
    n_out: usize,
    max_block: usize,
) -> usize {
    let ins = inputs.iter().take(n_in).map(|c| c.len());
    let outs = outputs.iter().take(n_out).map(|c| c.len());
    let n = ins.chain(outs).min().unwrap_or(0).min(max_block);
    for out in outputs.iter_mut() {
        if let Some(rest) = out.get_mut(n..) {
            rest.fill(0.0);
        }
    }
    n
}
