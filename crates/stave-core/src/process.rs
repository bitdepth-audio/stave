//! [`Block`]: one `process` call's audio, events and parameter changes.

use crate::buffer::{InputBuffer, OutputBuffer};
use crate::event::Event;
use crate::params::ParamId;
use stave_harmony::HarmonyContext;

/// One host parameter change on the block's timeline.
///
/// `value` is in the parameter's declared (plain) units; the wrappers
/// convert their wire representation before building it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ParamChange {
    pub id: ParamId,
    /// Frame offset from the start of the block.
    pub frame: usize,
    pub value: f64,
    pub kind: ParamChangeKind,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ParamChangeKind {
    Value,
    Modulation,
}

/// The parameter timeline for one process call, ordered by frame.
///
/// The latest target is also in the shared parameter table; a
/// [`Smoother`](crate::params::Smoother) reads this when timing inside
/// the block matters.
#[derive(Copy, Clone, Debug)]
pub struct ParamBlock<'a> {
    changes: &'a [ParamChange],
    dropped: u32,
}

impl<'a> ParamBlock<'a> {
    pub const fn new(changes: &'a [ParamChange]) -> Self {
        Self {
            changes,
            dropped: 0,
        }
    }

    /// A block whose fixed wrapper buffer overflowed by `dropped` points.
    pub const fn with_dropped(changes: &'a [ParamChange], dropped: u32) -> Self {
        Self { changes, dropped }
    }

    pub const fn empty() -> Self {
        Self::new(&[])
    }

    pub fn changes(self) -> &'a [ParamChange] {
        self.changes
    }

    /// Host points left out because the wrapper's bounded storage was
    /// full (also counted as a fault).
    pub const fn dropped(self) -> u32 {
        self.dropped
    }
}

/// Everything a plugin needs to process one block of audio. Built by the
/// format wrappers (and test harnesses); read through its methods.
pub struct Block<'a> {
    sample_rate: f32,
    frames: usize,
    transport: Option<Transport>,
    harmony: Option<HarmonyContext>,
    input: InputBuffer<'a>,
    output: OutputBuffer<'a>,
    aux_in: &'a [InputBuffer<'a>],
    /// Lent by [`with_aux_out`](Self::with_aux_out) as `&mut` (so the
    /// block alone reaches them) and kept shared, so `Block` stays
    /// covariant; written only through views made under `&mut self`.
    aux_out: &'a [OutputBuffer<'a>],
    params: ParamBlock<'a>,
    events: &'a [Event],
}

impl<'a> Block<'a> {
    /// A block of `frames` frames at `sample_rate` Hz: no aux inputs or
    /// outputs, no transport, no events, no parameter changes until the
    /// `with_` methods add them.
    pub fn new(
        sample_rate: f32,
        frames: usize,
        input: InputBuffer<'a>,
        output: OutputBuffer<'a>,
    ) -> Self {
        Self {
            sample_rate,
            frames,
            transport: None,
            harmony: None,
            input,
            output,
            aux_in: &[],
            aux_out: &[],
            params: ParamBlock::empty(),
            events: &[],
        }
    }

    /// Aux (sidechain) inputs, one per aux input bus of the served
    /// layout, in order; an unconnected bus is [`InputBuffer::empty`].
    pub fn with_aux_in(mut self, aux: &'a [InputBuffer<'a>]) -> Self {
        self.aux_in = aux;
        self
    }

    /// Aux outputs, one per aux output bus of the served layout, in
    /// order, each zeroed for the block (so a bus the plugin never writes
    /// is silence); an unconnected bus is [`OutputBuffer::empty`]. None
    /// aliases the main output or another.
    pub fn with_aux_out<'b: 'a>(mut self, aux: &'a mut [OutputBuffer<'b>]) -> Self {
        self.aux_out = aux;
        self
    }

    pub fn with_transport(mut self, transport: Option<Transport>) -> Self {
        self.transport = transport;
        self
    }

    /// The song harmony at this block's first frame, when supplied by the host.
    pub fn with_harmony(mut self, harmony: Option<HarmonyContext>) -> Self {
        self.harmony = harmony;
        self
    }

    /// Musical events, ordered by frame.
    pub fn with_events(mut self, events: &'a [Event]) -> Self {
        self.events = events;
        self
    }

    /// Parameter changes, ordered by frame.
    pub fn with_params(mut self, params: ParamBlock<'a>) -> Self {
        self.params = params;
        self
    }

    /// Frames in this block.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Hz.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// The host's timeline, when it gives one.
    pub fn transport(&self) -> Option<&Transport> {
        self.transport.as_ref()
    }

    /// The song harmony at this block's first frame, when the host provides it.
    pub fn harmony(&self) -> Option<&HarmonyContext> {
        self.harmony.as_ref()
    }

    /// Musical events (notes), ordered by frame. Parameter changes have
    /// their own timeline ([`params`](Self::params)).
    pub fn events(&self) -> &'a [Event] {
        self.events
    }

    /// The parameter changes inside this block.
    pub fn params(&self) -> ParamBlock<'a> {
        self.params
    }

    /// The main input (no channels for an instrument).
    pub fn input(&self) -> &InputBuffer<'a> {
        &self.input
    }

    /// The main output.
    pub fn output(&mut self) -> &mut OutputBuffer<'a> {
        &mut self.output
    }

    /// The main input and output at once: read one while writing the
    /// other.
    pub fn io(&mut self) -> (&InputBuffer<'a>, &mut OutputBuffer<'a>) {
        (&self.input, &mut self.output)
    }

    /// Aux input `i` of the served layout; `None` past the declared aux
    /// inputs (an unconnected one has no channels). It borrows the host's
    /// buffers, not the block, so it stays readable inside
    /// [`lanes`](Self::lanes)`().run`:
    ///
    /// ```ignore
    /// let sidechain = block.aux_in(0).filter(|aux| aux.channel_count() > 0);
    /// block.lanes::<2>().run(|frame| {
    ///     let key = sidechain.map_or(0.0, |aux| aux.channel(0)[frame.index()]);
    ///     // …
    /// });
    /// ```
    pub fn aux_in(&self, i: usize) -> Option<&'a InputBuffer<'a>> {
        self.aux_in.get(i)
    }

    /// Aux output `i` of the served layout, zeroed at the start of the
    /// block; `None` past the declared aux outputs (an unconnected one
    /// has no channels). Per frame, inside [`lanes`](Self::lanes)`().run`,
    /// write it with [`LaneFrame::write_aux`](crate::LaneFrame::write_aux).
    pub fn aux_out(&mut self, i: usize) -> Option<OutputBuffer<'_>> {
        // SAFETY: `&mut self` is the only way to the aux outputs
        // (`with_aux_out` took them by `&mut`), and the view borrows it.
        self.aux_out.get(i).map(|bus| unsafe { bus.view() })
    }

    /// The main output and every aux output at once, in order: write a
    /// voice into its own bus and the main mix in one pass.
    ///
    /// ```ignore
    /// let (main, pads) = block.outputs();
    /// for (pad, mut bus) in self.pads.iter_mut().zip(pads) {
    ///     pad.add_into(main, &mut bus);
    /// }
    /// ```
    pub fn outputs(
        &mut self,
    ) -> (
        &mut OutputBuffer<'a>,
        impl ExactSizeIterator<Item = OutputBuffer<'_>> + '_,
    ) {
        let aux_out: &[OutputBuffer<'_>] = self.aux_out;
        // SAFETY: as in `aux_out`; each bus is lent once, and none aliases
        // the main output (`with_aux_out`'s contract).
        let buses = aux_out.iter().map(|bus| unsafe { bus.view() });
        (&mut self.output, buses)
    }

    /// The aux outputs, for the framework's lane walk.
    pub(crate) fn aux_out_buffers(&self) -> &[OutputBuffer<'a>] {
        self.aux_out
    }
}

/// The host's timeline. Every field the host can leave out is an
/// `Option` — a made-up tempo is worse than none.
#[derive(Copy, Clone, Debug, Default)]
pub struct Transport {
    pub playing: bool,
    pub tempo_bpm: Option<f64>,
    /// Musical position in quarter notes.
    pub ppq_position: Option<f64>,
    pub song_pos_seconds: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_block_filters_and_reports_overflow() {
        let changes = [
            ParamChange {
                id: ParamId(2),
                frame: 7,
                value: 0.5,
                kind: ParamChangeKind::Value,
            },
            ParamChange {
                id: ParamId(3),
                frame: 9,
                value: 1.0,
                kind: ParamChangeKind::Modulation,
            },
        ];
        let block = ParamBlock::with_dropped(&changes, 4);
        assert_eq!(block.changes().len(), 2);
        assert_eq!(block.dropped(), 4);
    }
}
