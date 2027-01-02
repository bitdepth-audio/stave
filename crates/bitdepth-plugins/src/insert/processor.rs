//! `InsertProcessor`: a hosted plugin's audio half as an engine processor.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bitdepth_engine::automation::LaneReader;
use bitdepth_engine::ring::{Consumer, Producer};
use bitdepth_engine::{EventKind, ProcessContext, Processor};
use stave_core::event::Event;
use stave_host::instance::{Layout, Tail};
use stave_host::realtime::{self as host, Block, Expression, ParamChange};

use super::channels::Channels;
use super::lane::{ParamLane, MIN_SPACING};
use super::notes::{HeldNotes, MAX_RELEASES, MAX_RESETS};
use super::pool::PoolBridge;
use super::timeline::Timeline;
use super::{transport, Delivery, Set, SET_CAPACITY};

/// Engine events one block may carry for this insert.
const EVENT_CAPACITY: usize = 1024;

/// A hosted plugin running as a `bitdepth_engine::Processor`.
///
/// Each block it gathers the plugin's parameter changes, in frame order:
/// its automation lanes' values (while the transport plays), the sets
/// the [`InsertControl`](crate::InsertControl) queued (at frame 0), and
/// the engine's `Param` events (normalized values, addressed by the
/// plugin's parameter index). A parameter whose lane is driving it this
/// block takes no other change. Notes and expression (control changes,
/// pitch bend, channel pressure) pass through; an all-notes-off also
/// lifts the sustain pedal and centres the bend. The plugin runs in
/// windows of at most the block size it was opened with, its channels
/// folded to the track's, with the engine's task pool lent to it.
///
/// Every buffer is sized at open, [`InsertProcessor::automate`] or
/// `prepare`; `process` never allocates.
///
/// Dropping it while its [`InsertControl`](crate::InsertControl) lives
/// leaves the plugin open; keep the control until the engine has
/// retired this processor, so the plugin is torn down on the main thread.
pub struct InsertProcessor {
    plugin: Box<dyn host::Processor>,
    layout: Layout,
    params: usize,
    lanes: Vec<ParamLane>,
    sets: Consumer<Set>,
    delivery: Arc<Delivery>,
    echo: Producer<(u32, f64, u64)>,
    changes: Timeline<ParamChange>,
    notes: Timeline<Event>,
    expression: Timeline<Expression>,
    held: HeldNotes,
    channels: Channels,
    /// The engine block size `prepare` last gave; 0 before it.
    engine_block: usize,
    /// The MPE setting last handed the plugin (as [`Delivery`]'s `mpe`).
    mpe: u32,
    /// The plugin's uncarried count as last read (it may restart).
    uncarried: u64,
    /// Prepared at a rate other than the plugin was opened at: output is
    /// silence until the insert is reopened (shared with the control).
    stale: Arc<AtomicBool>,
}

/// What an insert's processor shares with its control: the parameter
/// sets it receives, the values it echoes back, MIDI delivery, and the
/// stale-rate flag.
pub(super) struct Links {
    pub sets: Consumer<Set>,
    pub echo: Producer<(u32, f64, u64)>,
    pub delivery: Arc<Delivery>,
    pub stale: Arc<AtomicBool>,
}

impl InsertProcessor {
    pub(super) fn new(
        plugin: Box<dyn host::Processor>,
        params: usize,
        output_capacity: usize,
        discrete_outputs: bool,
        links: Links,
    ) -> Self {
        let Links {
            sets,
            echo,
            delivery,
            stale,
        } = links;
        let layout = plugin.layout();
        Self {
            channels: Channels::new(
                layout.inputs,
                output_capacity,
                layout.max_block,
                discrete_outputs,
            ),
            plugin,
            layout,
            params,
            lanes: Vec::new(),
            sets,
            delivery,
            echo,
            changes: Timeline::new(),
            notes: Timeline::new(),
            expression: Timeline::new(),
            held: HeldNotes::default(),
            engine_block: 0,
            mpe: 0,
            uncarried: 0,
            stale,
        }
    }

    /// Drive parameter `index` from `lane` while the transport plays and
    /// the lane is active, replacing any lane it had. Allocates: call
    /// before the processor goes to the engine.
    pub fn automate(&mut self, index: u32, lane: LaneReader) -> Result<(), String> {
        if index as usize >= self.params {
            return Err(format!(
                "no parameter {index}: the plugin has {}",
                self.params
            ));
        }
        self.lanes.retain(|l| l.index != index);
        self.lanes.push(ParamLane::new(index, lane));
        if self.engine_block > 0 {
            self.reserve(self.engine_block);
        }
        Ok(())
    }

    /// Size every per-block buffer for engine blocks of `max_block`.
    fn reserve(&mut self, max_block: usize) {
        for lane in &mut self.lanes {
            lane.prepare(max_block);
        }
        let per_lane = max_block / MIN_SPACING + 1;
        self.changes.reserve(
            SET_CAPACITY.max(self.params).next_power_of_two()
                + EVENT_CAPACITY
                + self.lanes.len() * per_lane,
        );
        self.notes.reserve(EVENT_CAPACITY + MAX_RELEASES);
        self.expression.reserve(EVENT_CAPACITY + MAX_RESETS);
    }

    /// Whether a lane drives parameter `index` this block.
    fn automated(&self, index: u32) -> bool {
        self.lanes.iter().any(|l| l.live && l.index == index)
    }

    /// Gather the block's changes, notes and expression; returns the
    /// ticket of the last parameter set taken.
    fn gather(&mut self, cx: &ProcessContext) -> Option<u64> {
        self.changes.clear();
        self.notes.clear();
        self.expression.clear();
        let rate = self.layout.sample_rate;
        let previous = self.delivery.processed.load(Ordering::Relaxed);
        for lane in &mut self.lanes {
            let echo = &mut self.echo;
            lane.render(&cx.transport, rate, cx.frames, &mut self.changes, |i, v| {
                // A full ring only delays the controller's view; drop it.
                let _ = echo.push((i, v, previous));
            });
        }
        let mut last = None;
        while let Some(set) = self.sets.pop() {
            last = Some(set.ticket);
            if set.ticket <= self.delivery.discarded.load(Ordering::Acquire) {
                continue;
            }
            let automated = self
                .lanes
                .iter()
                .find(|lane| lane.index == set.index && lane.live);
            if let Some(value) = automated.and_then(ParamLane::current) {
                // The new touch was overridden in this very block. Even a
                // held lane with no movement needs to tell the controller.
                let _ = self.echo.push((set.index, value, set.ticket));
            } else {
                self.changes.push(ParamChange::new(0, set.index, set.value));
            }
        }
        for e in cx.events {
            match e.kind {
                EventKind::Param { index, value } => {
                    if (index as usize) < self.params && !self.automated(index) {
                        self.changes.push(ParamChange::new(e.frame, index, value));
                    }
                }
                _ => {
                    self.held
                        .translate(e, &mut self.notes, &mut self.expression);
                }
            }
        }
        last
    }
}

impl Processor for InsertProcessor {
    /// Sizes the per-block buffers. The plugin itself was set up at open:
    /// a different `sample_rate` marks the insert stale (silent, see
    /// [`InsertControl::needs_reopen`](crate::InsertControl::needs_reopen)).
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.stale
            .store(sample_rate != self.layout.sample_rate, Ordering::Release);
        self.engine_block = max_block;
        self.reserve(max_block);
    }

    fn latency(&self) -> u32 {
        self.plugin.latency()
    }

    /// The plugin's tail; an instrument always runs (held notes sound
    /// with no new events and no input).
    fn tail(&self) -> Option<u32> {
        // Let a parameter reach the DSP while stopped or fed by silence.
        if !self.sets.is_empty() {
            return None;
        }
        match self.plugin.tail() {
            _ if self.layout.is_instrument() => None,
            Tail::Infinite => None,
            Tail::Samples(n) => Some(n),
        }
    }

    /// An effect or instrument sounds only from its input and events, so it
    /// may sleep once inaudible, unless a parameter change is still on its
    /// way to the plug-in.
    fn may_sleep(&self, _transport: &bitdepth_engine::Transport) -> bool {
        self.sets.is_empty()
    }

    /// Resets the plugin (its format's own reset) and forgets the notes,
    /// pedals and bends it held: the reset silenced them.
    fn reset(&mut self) {
        self.plugin.reset();
        self.held = HeldNotes::default();
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        if self.stale.load(Ordering::Relaxed) {
            for out in cx.outputs.iter_mut() {
                out[..cx.frames].fill(0.0);
            }
            return;
        }
        self.follow_mpe();
        let last = self.gather(cx);
        let pool = PoolBridge(cx.pool);
        let base_info = transport::info(&cx.transport, self.layout.sample_rate, 0);
        let mut start = 0;
        while start < cx.frames {
            let end = (start + self.layout.max_block).min(cx.frames);
            let info = if start > 0 && cx.transport.playing {
                transport::info(&cx.transport, self.layout.sample_rate, start)
            } else {
                base_info
            };
            let ctx = Block::new(
                self.notes.window(start, end),
                self.changes.window(start, end),
            )
            .with_expression(self.expression.window(start, end))
            .with_pool(&pool)
            .with_transport(&info)
            .with_harmony(cx.harmony);
            let plugin = &mut self.plugin;
            let outputs = plugin.layout().outputs;
            self.channels
                .run(cx.inputs, cx.outputs, start, end, outputs, |ins, outs| {
                    plugin.process(ins, outs, &ctx)
                });
            start = end;
        }
        if let Some(ticket) = last {
            self.delivery.processed.store(ticket, Ordering::Release);
        }
        let uncarried = self.plugin.uncarried_note_expression();
        if uncarried != self.uncarried {
            let new = uncarried.checked_sub(self.uncarried).unwrap_or(uncarried);
            self.delivery.uncarried.fetch_add(new, Ordering::Relaxed);
            self.uncarried = uncarried;
        }
    }
}

impl InsertProcessor {
    /// Take the control's MPE setting once no note is held (a note
    /// sounding across the switch would not be released the other way).
    fn follow_mpe(&mut self) {
        let want = self.delivery.mpe.load(Ordering::Acquire);
        if want == self.mpe || !self.held.idle() {
            return;
        }
        self.mpe = want;
        self.plugin
            .set_mpe((want != 0).then(|| stave_core::mpe::EncoderConfig {
                bend_range: f32::from_bits(want),
                ..stave_core::mpe::EncoderConfig::default()
            }));
        self.uncarried = self.plugin.uncarried_note_expression();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_engine::ring::ring;
    use std::sync::Mutex;

    /// An instrument that takes nothing per-note: it counts every
    /// note expression it is given as uncarried, and records its MPE
    /// settings.
    struct Flat {
        uncarried: u64,
        mpe: Arc<Mutex<Vec<Option<f32>>>>,
        resets: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl host::Processor for Flat {
        fn layout(&self) -> Layout {
            Layout {
                inputs: 0,
                outputs: 2,
                sample_rate: 48_000.0,
                max_block: 64,
            }
        }
        fn latency(&self) -> u32 {
            0
        }
        fn tail(&self) -> Tail {
            Tail::Samples(0)
        }
        fn process(&mut self, _: &[&[f32]], _: &mut [&mut [f32]], cx: &Block<'_>) {
            self.uncarried += cx
                .events
                .iter()
                .filter(|e| matches!(e.kind, stave_core::EventKind::NoteExpression(_)))
                .count() as u64;
        }
        fn set_mpe(&mut self, mpe: Option<stave_core::mpe::EncoderConfig>) {
            self.mpe.lock().unwrap().push(mpe.map(|c| c.bend_range));
            self.uncarried = 0;
        }
        fn uncarried_note_expression(&self) -> u64 {
            self.uncarried
        }
        fn reset(&mut self) {
            self.resets.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn block(p: &mut InsertProcessor, events: &[bitdepth_engine::Event]) {
        let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
        let mut outputs: [&mut [f32]; 2] = [&mut l, &mut r];
        let mut cx = ProcessContext {
            inputs: &[],
            outputs: &mut outputs,
            frames: 64,
            events,
            transport: bitdepth_engine::Transport::default(),
            harmony: None,
            pool: &bitdepth_engine::InlinePool,
        };
        p.process(&mut cx);
    }

    #[test]
    fn mpe_waits_for_no_held_note_and_uncarried_expression_is_reported() {
        use bitdepth_engine::event::note_expr;
        use bitdepth_engine::Event as E;
        let mpe = Arc::new(Mutex::new(Vec::new()));
        let (_sets_tx, sets) = ring(4);
        let (echo, _echo_rx) = ring(4);
        let delivery = Arc::new(Delivery::default());
        let links = Links {
            sets,
            echo,
            delivery: delivery.clone(),
            stale: Arc::new(AtomicBool::new(false)),
        };
        let flat = Flat {
            uncarried: 0,
            mpe: mpe.clone(),
            resets: Default::default(),
        };
        let mut p = InsertProcessor::new(Box::new(flat), 0, 2, false, links);
        p.prepare(48_000.0, 64);
        let on = EventKind::NoteOn {
            channel: 0,
            key: 60,
            velocity: 1.0,
            tuning: 0.0,
            id: 3,
        };
        let bend = EventKind::NoteExpr {
            id: 3,
            channel: 0,
            key: 60,
            kind: note_expr::PITCH,
            value: 1.0,
        };
        block(&mut p, &[E::new(0, on), E::new(1, bend), E::new(2, bend)]);
        assert_eq!(delivery.uncarried.load(Ordering::Relaxed), 2, "reported");
        // Asked for MPE while the note is held: it waits.
        delivery.mpe.store(48f32.to_bits(), Ordering::Release);
        block(&mut p, &[E::new(0, bend)]);
        assert!(mpe.lock().unwrap().is_empty());
        assert_eq!(delivery.uncarried.load(Ordering::Relaxed), 3);
        block(&mut p, &[E::new(0, EventKind::AllNotesOff)]);
        block(&mut p, &[]);
        assert_eq!(*mpe.lock().unwrap(), [Some(48.0)]);
        // The plugin's restarted count does not lose the total.
        block(&mut p, &[E::new(0, on), E::new(1, bend)]);
        assert_eq!(delivery.uncarried.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn a_reset_resets_the_plugin_and_forgets_its_held_notes() {
        use bitdepth_engine::Event as E;
        let mpe = Arc::new(Mutex::new(Vec::new()));
        let resets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (_sets_tx, sets) = ring(4);
        let (echo, _echo_rx) = ring(4);
        let delivery = Arc::new(Delivery::default());
        let links = Links {
            sets,
            echo,
            delivery: delivery.clone(),
            stale: Arc::new(AtomicBool::new(false)),
        };
        let flat = Flat {
            uncarried: 0,
            mpe: mpe.clone(),
            resets: resets.clone(),
        };
        let mut p = InsertProcessor::new(Box::new(flat), 0, 2, false, links);
        p.prepare(48_000.0, 64);
        let on = EventKind::NoteOn {
            channel: 0,
            key: 60,
            velocity: 1.0,
            tuning: 0.0,
            id: 3,
        };
        block(&mut p, &[E::new(0, on)]);
        // A held note holds back an MPE switch...
        delivery.mpe.store(48f32.to_bits(), Ordering::Release);
        block(&mut p, &[]);
        assert!(mpe.lock().unwrap().is_empty());
        // ...until the reset silenced it.
        p.reset();
        assert_eq!(resets.load(Ordering::Relaxed), 1, "the plugin's reset");
        block(&mut p, &[]);
        assert_eq!(*mpe.lock().unwrap(), [Some(48.0)]);
    }
}
