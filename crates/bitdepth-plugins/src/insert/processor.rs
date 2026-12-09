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

    fn process(&mut self, cx: &mut ProcessContext) {
        if self.stale.load(Ordering::Relaxed) {
            for out in cx.outputs.iter_mut() {
                out[..cx.frames].fill(0.0);
            }
            return;
        }
        let last = self.gather(cx);
        let pool = PoolBridge(cx.pool);
        let base_info = transport::info(&cx.transport, self.layout.sample_rate, 0);
        let mut start = 0;
        while start < cx.frames {
            let end = (start + self.layout.max_block).min(cx.frames);
            let info = if start > 0 && cx.transport.playing {
                transport::info(&cx.transport, self.layout.sample_rate, start)
            } else {
                base_info.clone()
            };
            let ctx = Block::new(
                self.notes.window(start, end),
                self.changes.window(start, end),
            )
            .with_expression(self.expression.window(start, end))
            .with_pool(&pool)
            .with_transport(&info);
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
    }
}
