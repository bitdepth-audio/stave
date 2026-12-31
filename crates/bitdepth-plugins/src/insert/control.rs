//! `InsertControl`: a hosted plugin's main-thread half.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bitdepth_engine::ring::{Consumer, Producer};
use stave_host::instance::Layout;
use stave_host::realtime::{Controller, EditorOwner, Notices, ParamInfo};

use super::{Delivery, Set};

/// The main-thread side of an insert: parameters, state, presets,
/// notifications and the editor handle. Not `Send`: plugin formats pin
/// these calls to the thread that opened the plugin.
///
/// Parameter indexes are positions in [`InsertControl::params`], the
/// same indexes the engine's `Param` events and
/// [`InsertProcessor::automate`](crate::InsertProcessor::automate) use.
/// Values are the plugin's normalized positions, `0..=1`.
pub struct InsertControl {
    controller: Controller,
    layout: Layout,
    stereo_outputs: Vec<String>,
    sets: Producer<Set>,
    ticket: u64,
    latest: BTreeMap<u32, Set>,
    delivery: Arc<Delivery>,
    echo: Consumer<(u32, f64, u64)>,
    stale: Arc<AtomicBool>,
}

impl InsertControl {
    pub(super) fn new(
        controller: Controller,
        layout: Layout,
        stereo_outputs: Vec<String>,
        sets: Producer<Set>,
        echo: Consumer<(u32, f64, u64)>,
        delivery: Arc<Delivery>,
        stale: Arc<AtomicBool>,
    ) -> Self {
        Self {
            controller,
            layout,
            stereo_outputs,
            sets,
            echo,
            stale,
            delivery,
            ticket: 0,
            latest: BTreeMap::new(),
        }
    }

    /// The plugin's own name.
    pub fn name(&self) -> &str {
        self.controller.name()
    }

    /// Driven by notes, with no audio input.
    pub fn is_instrument(&self) -> bool {
        self.layout.is_instrument()
    }

    /// Real, contiguous stereo output buses advertised by a VST3, including
    /// buses not activated for this instance. Other formats return no buses.
    pub fn stereo_output_buses(&self) -> &[String] {
        &self.stereo_outputs
    }

    /// See `stave_host`'s `ControlPort::reactivate`.
    ///
    /// # Safety
    /// The DAW must own the engine outside its callback during this entire
    /// call (or the processor is not in the engine yet).
    pub unsafe fn reactivate(&mut self) -> Result<(), String> {
        // SAFETY: the same suspension contract applies to the native controller.
        unsafe { self.controller.reactivate() }
    }

    /// Reconfigure this instrument without replacing its kit, controller or processor.
    ///
    /// # Safety
    /// The DAW must own the engine outside its callback during this entire call.
    pub unsafe fn reconfigure_stereo_outputs(&mut self, count: usize) -> Result<(), String> {
        // SAFETY: the same suspension contract applies to the native controller.
        unsafe { self.controller.reconfigure_stereo_outputs(count) }?;
        self.layout.outputs = 2 * count;
        Ok(())
    }

    /// The plugin's own input and output channel counts (the insert
    /// folds them to the track's).
    pub fn channels(&self) -> (usize, usize) {
        (self.layout.inputs, self.layout.outputs)
    }

    /// Every parameter, in index order: name, unit, plain range
    /// (`min..=max`), plain default, steps, read-only.
    pub fn params(&self) -> &[ParamInfo] {
        self.controller.params()
    }

    /// The index of the parameter `name` names (case-insensitive).
    pub fn param_index(&self, name: &str) -> Option<u32> {
        self.controller.param_index(name)
    }

    /// The parameter's default as a normalized value.
    pub fn default_value(&mut self, index: u32) -> Option<f64> {
        let plain = self.controller.param(index)?.default;
        self.controller.to_normalized(index, plain)
    }

    /// The plugin's text for the parameter at `normalized` ("-6.0 dB"),
    /// where the plugin gives one.
    pub fn display(&mut self, index: u32, normalized: f64) -> Option<String> {
        self.controller.display(index, normalized)
    }

    /// The plugin's plain value at this normalized position, including its taper.
    pub fn plain_value(&mut self, index: u32, normalized: f64) -> Option<f64> {
        self.controller.to_plain(index, normalized)
    }

    /// A submitted edit is authoritative until the audio block has consumed it.
    /// CLAP and AU commonly expose only the processor's last completed value.
    pub fn value(&mut self, index: u32) -> Option<f64> {
        if let Some(set) = self.latest.get(&index) {
            if set.ticket > self.delivery.processed.load(Ordering::Acquire) {
                return Some(set.value);
            }
        }
        let plain = self.controller.value(index)?;
        self.controller.to_normalized(index, plain)
    }

    /// Edits the next component state blob may not contain yet, ordered by
    /// submission. A pending program selection supersedes prior manual values.
    pub fn pending_values(&self) -> Vec<(u32, f64, bool)> {
        let processed = self.delivery.processed.load(Ordering::Acquire);
        let mut sets: Vec<_> = self
            .latest
            .values()
            .filter(|s| s.ticket > processed)
            .collect();
        sets.sort_unstable_by_key(|s| s.ticket);
        sets.into_iter()
            .filter_map(|s| {
                let info = self.controller.param(s.index)?;
                Some((info.id.0, s.value, info.program))
            })
            .collect()
    }

    /// Whether the edits fit in the processor queue.
    pub fn can_queue_edits(&self, count: usize) -> bool {
        count <= self.sets.remaining()
    }

    /// Set the parameter to `normalized`: queued for the processor's next
    /// block (where an active automation lane overrides it) and told to
    /// the plugin's controller, so its editor follows. False for a
    /// missing or read-only parameter, or a full queue.
    pub fn set_value(&mut self, index: u32, normalized: f64) -> bool {
        if !normalized.is_finite() || self.controller.param(index).is_none_or(|p| p.read_only) {
            return false;
        }
        let normalized = normalized.clamp(0.0, 1.0);
        let set = Set {
            ticket: self.ticket + 1,
            index,
            value: normalized,
        };
        if self.sets.push(set).is_err() {
            return false;
        }
        self.ticket = set.ticket;
        self.latest.insert(index, set);
        self.controller.sync(index, normalized);
        true
    }

    /// The plugin's state, as a project stores it.
    pub fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.controller.save_state().map_err(|e| e.to_string())
    }

    /// Restore state from [`InsertControl::save_state`].
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.controller
            .load_state(bytes)
            .map_err(|e| e.to_string())?;
        self.delivery
            .discarded
            .store(self.ticket, Ordering::Release);
        self.latest.clear();
        while self.echo.pop().is_some() {}
        Ok(())
    }

    /// Save a standard preset using the plugin format's native support.
    pub fn save_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.controller.save_preset(path)
    }

    /// Load a standard preset using the plugin format's native support.
    pub fn load_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.controller.load_preset(path)
    }

    /// The plugin's factory presets: the names of its program-change
    /// parameter's positions (VST3 program lists). Empty when it has none.
    pub fn presets(&self) -> &[String] {
        self.program().map_or(&[], |(_, p)| &p.step_names)
    }

    /// Select preset `index` of [`InsertControl::presets`]. False when
    /// there is no such preset or the set could not be queued.
    pub fn apply_preset(&mut self, index: usize) -> bool {
        let Some((param, info)) = self.program() else {
            return false;
        };
        if index >= info.step_names.len() {
            return false;
        }
        let normalized = index as f64 / f64::from(info.step_count.saturating_sub(1).max(1));
        self.set_value(param, normalized)
    }

    fn program(&self) -> Option<(u32, &ParamInfo)> {
        let params = self.controller.params();
        let i = params
            .iter()
            .position(|p| p.program && !p.step_names.is_empty())?;
        Some((i as u32, &params[i]))
    }

    /// Main-thread housekeeping; call it from the idle loop. Forwards
    /// edits made in the plugin's editor to the processor, tells the
    /// plugin's controller the values automation sent, and returns what
    /// the plugin flagged since the last call. On `latency_changed`,
    /// resubmit the graph with this insert so delay compensation follows.
    pub fn poll(&mut self) -> Notices {
        let (sets, ticket, pending) = (&mut self.sets, &mut self.ticket, &mut self.latest);
        self.controller.drain_edits(|index, value| {
            // A full queue drops the edit; the editor shows the value
            // the plugin's controller holds, so the next edit resyncs.
            let set = Set {
                ticket: *ticket + 1,
                index,
                value,
            };
            if sets.push(set).is_ok() {
                *ticket = set.ticket;
                pending.insert(index, set);
            }
        });
        while let Some((index, value, after_ticket)) = self.echo.pop() {
            // An automation echo already in flight when the user touched a
            // control must not rewind that newer controller value.
            if self
                .latest
                .get(&index)
                .is_none_or(|s| s.ticket <= after_ticket)
            {
                self.controller.sync(index, value);
            }
        }
        self.controller.poll()
    }

    /// Send per-note expression to a plugin that takes only MIDI 1.0 as
    /// MPE (lower zone, its member channels bent ±`bend_range` semitones),
    /// or `None` for plain notes on their own channels. Plugins with
    /// per-note input of their own (CLAP, VST3 note expression, MIDI 2.0
    /// Audio Units) are unaffected. The processor takes it at the next
    /// block with no note held.
    pub fn set_mpe(&self, bend_range: Option<f32>) {
        let bits = bend_range.map_or(0, |r| r.max(f32::MIN_POSITIVE).to_bits());
        self.delivery.mpe.store(bits, Ordering::Release);
    }

    /// Per-note expression the plugin could not be sent since it opened
    /// (it declares no per-note input and no MIDI, or MPE cannot carry
    /// the kind): the host reports it on the track.
    pub fn uncarried_note_expression(&self) -> u64 {
        self.delivery.uncarried.load(Ordering::Relaxed)
    }

    /// True when the engine prepared the processor at a sample rate other
    /// than the one the insert was opened at: it outputs silence until
    /// the plugin is reopened at the new rate (state carries over through
    /// [`InsertControl::save_state`]).
    pub fn needs_reopen(&self) -> bool {
        self.stale.load(Ordering::Acquire)
    }

    /// What the plugin's own editor opens from (a VST3 edit controller or
    /// a CLAP instance), for `bitdepth_editor::Editor::open_vst3` /
    /// `open_clap`. `None` for Audio Units.
    ///
    /// Safety: borrowed. Valid while this control lives (it holds the
    /// plugin open), on the main thread only; close any editor made from
    /// it before dropping the control.
    pub fn editor_owner(&self) -> Option<EditorOwner> {
        self.controller.editor_owner()
    }
}
