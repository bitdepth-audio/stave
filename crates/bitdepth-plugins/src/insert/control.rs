//! `InsertControl`: a hosted plugin's main-thread half.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bitdepth_engine::ring::{Consumer, Producer};
use stave_host::instance::Layout;
use stave_host::realtime::{Controller, EditorOwner, Notices, ParamInfo};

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
    sets: Producer<(u32, f64)>,
    echo: Consumer<(u32, f64)>,
    stale: Arc<AtomicBool>,
}

impl InsertControl {
    pub(super) fn new(
        controller: Controller,
        layout: Layout,
        sets: Producer<(u32, f64)>,
        echo: Consumer<(u32, f64)>,
        stale: Arc<AtomicBool>,
    ) -> Self {
        Self { controller, layout, sets, echo, stale }
    }

    /// The plugin's own name.
    pub fn name(&self) -> &str {
        self.controller.name()
    }

    /// Driven by notes, with no audio input.
    pub fn is_instrument(&self) -> bool {
        self.layout.is_instrument()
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

    /// The parameter's normalized value now, read from the plugin.
    pub fn value(&mut self, index: u32) -> Option<f64> {
        let plain = self.controller.value(index)?;
        self.controller.to_normalized(index, plain)
    }

    /// Set the parameter to `normalized`: queued for the processor's next
    /// block (where an active automation lane overrides it) and told to
    /// the plugin's controller, so its editor follows. False for a
    /// missing or read-only parameter, or a full queue.
    pub fn set_value(&mut self, index: u32, normalized: f64) -> bool {
        if self.controller.param(index).is_none_or(|p| p.read_only) {
            return false;
        }
        let normalized = normalized.clamp(0.0, 1.0);
        if self.sets.push((index, normalized)).is_err() {
            return false;
        }
        self.controller.sync(index, normalized);
        true
    }

    /// The plugin's state, as a project stores it.
    pub fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.controller.save_state().map_err(|e| e.to_string())
    }

    /// Restore state from [`InsertControl::save_state`].
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.controller.load_state(bytes).map_err(|e| e.to_string())
    }

    /// The plugin's factory presets: the names of its program-change
    /// parameter's positions (VST3 program lists). Empty when it has none.
    pub fn presets(&self) -> &[String] {
        self.program().map_or(&[], |(_, p)| &p.step_names)
    }

    /// Select preset `index` of [`InsertControl::presets`]. False when
    /// there is no such preset or the set could not be queued.
    pub fn apply_preset(&mut self, index: usize) -> bool {
        let Some((param, info)) = self.program() else { return false };
        if index >= info.step_names.len() {
            return false;
        }
        let normalized = index as f64 / f64::from(info.step_count.max(1));
        self.set_value(param, normalized)
    }

    fn program(&self) -> Option<(u32, &ParamInfo)> {
        let params = self.controller.params();
        let i = params.iter().position(|p| p.program && !p.step_names.is_empty())?;
        Some((i as u32, &params[i]))
    }

    /// Main-thread housekeeping; call it from the idle loop. Forwards
    /// edits made in the plugin's editor to the processor, tells the
    /// plugin's controller the values automation sent, and returns what
    /// the plugin flagged since the last call. On `latency_changed`,
    /// resubmit the graph with this insert so delay compensation follows.
    pub fn poll(&mut self) -> Notices {
        let sets = &mut self.sets;
        self.controller.drain_edits(|index, value| {
            // A full queue drops the edit; the editor shows the value
            // the plugin's controller holds, so the next edit resyncs.
            let _ = sets.push((index, value));
        });
        while let Some((index, value)) = self.echo.pop() {
            self.controller.sync(index, value);
        }
        self.controller.poll()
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
