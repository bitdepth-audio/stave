//! The main-thread half of a split plugin.

use crate::instance::StateError;
use crate::param::position;

use super::{EditorOwner, Notices, ParamChange, ParamInfo};

/// What a format implements for its main-thread half. Every method runs
/// on the main thread (the [`Controller`] that owns the port is not
/// `Send`), concurrently with the processor's `process` on another
/// thread, as VST3, CLAP and Audio Units allow for these calls.
///
/// `index` is always a position in the controller's param list, already
/// checked to be in range; `info` is that param.
pub trait ControlPort {
    /// The param's plain value, read live from the plugin's side.
    fn value(&mut self, index: u32, info: &ParamInfo) -> f64;

    /// `plain` as the plugin's normalized position. Linear across
    /// `min..=max` unless the format has its own taper (VST3).
    fn to_normalized(&mut self, _index: u32, info: &ParamInfo, plain: f64) -> f64 {
        info.linear_normalized(plain)
    }

    /// The plain value at normalized position `normalized`.
    fn to_plain(&mut self, _index: u32, info: &ParamInfo, normalized: f64) -> f64 {
        info.linear_plain(normalized)
    }

    /// The plugin's own text for the param at `normalized`.
    fn display(&mut self, _index: u32, _info: &ParamInfo, _normalized: f64) -> Option<String> {
        None
    }

    /// Tell the plugin's main-thread side that the processor now has
    /// `normalized` (VST3: the edit controller's copy, so an editor
    /// follows automation). A no-op where both halves share one value.
    fn sync(&mut self, _index: u32, _info: &ParamInfo, _normalized: f64) {}

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        Err(StateError::Unsupported)
    }

    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), StateError> {
        Err(StateError::Unsupported)
    }

    /// Save a standard VST3 preset from the live instance, where supported.
    fn save_preset(&mut self, _path: &std::path::Path) -> Result<(), String> {
        Err("preset save is not supported by this plugin format".into())
    }

    /// Load a standard preset after checking its class id, where supported.
    fn load_preset(&mut self, _path: &std::path::Path) -> Result<(), String> {
        Err("preset load is not supported by this plugin format".into())
    }

    /// What the plugin flagged since the last poll, after doing any
    /// main-thread work it asked for (CLAP `request_callback`) and
    /// refreshing the [`Reported`](super::Reported) latency/tail the
    /// processor serves.
    fn poll(&mut self) -> Notices {
        Notices::default()
    }

    /// Edits the plugin's editor made since the last call, as (index,
    /// normalized): the engine forwards them to the processor as
    /// [`ParamChange`]s and records them as automation.
    fn edits(&mut self, _f: &mut dyn FnMut(u32, f64)) {}

    /// Change native bus activation while the caller owns the stopped audio engine.
    ///
    /// # Safety
    /// No process call may be running, or start until this returns.
    unsafe fn reconfigure_stereo_outputs(&mut self, _count: usize) -> Result<(), String> {
        Err("This plugin does not support changing stereo buses in place".into())
    }

    /// Deactivate and reactivate the plugin, so what it fixes at activation
    /// (an engine mode, and with it its latency) follows the state restored
    /// since. A no-op where the format has no activation to redo.
    ///
    /// # Safety
    /// No process call may be running, or start until this returns.
    unsafe fn reactivate(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// The object the plugin's own editor is created from; `None` for a
    /// format without one (stages, Audio Units here).
    fn editor_owner(&self) -> Option<EditorOwner> {
        None
    }
}

/// A plugin's main-thread half: its parameter list (fixed at split
/// time, so an index means the same param for the plugin's life),
/// state, notifications and editor edits.
///
/// Not `Send`: VST3 and CLAP pin these calls to the main thread, so it
/// stays on the thread that split the plugin.
pub struct Controller {
    name: String,
    params: Vec<ParamInfo>,
    port: Box<dyn ControlPort>,
}

impl Controller {
    pub fn new(name: String, params: Vec<ParamInfo>, port: Box<dyn ControlPort>) -> Self {
        Self { name, params, port }
    }

    /// What the plugin is called (as [`Opened::name`](crate::opened::Opened::name)).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Every param, in index order.
    pub fn params(&self) -> &[ParamInfo] {
        &self.params
    }

    pub fn param(&self, index: u32) -> Option<&ParamInfo> {
        self.params.get(index as usize)
    }

    /// The index of the param `name` names: an exact (case-insensitive)
    /// title, else a group-stripped leaf ([`crate::param::find`]'s rules).
    pub fn param_index(&self, name: &str) -> Option<u32> {
        position(&self.params, name, |p| &p.name).map(|i| i as u32)
    }

    /// The param's plain value now.
    pub fn value(&mut self, index: u32) -> Option<f64> {
        let info = self.params.get(index as usize)?;
        Some(self.port.value(index, info))
    }

    pub fn to_normalized(&mut self, index: u32, plain: f64) -> Option<f64> {
        let info = self.params.get(index as usize)?;
        Some(self.port.to_normalized(index, info, plain))
    }

    pub fn to_plain(&mut self, index: u32, normalized: f64) -> Option<f64> {
        let info = self.params.get(index as usize)?;
        Some(self.port.to_plain(index, info, normalized))
    }

    /// A change setting param `index` to `plain` at `frame`, for the
    /// processor (`None` for a missing or read-only param).
    pub fn change(&mut self, frame: u32, index: u32, plain: f64) -> Option<ParamChange> {
        let info = self.params.get(index as usize).filter(|p| !p.read_only)?;
        let value = self.port.to_normalized(index, info, plain);
        Some(ParamChange::new(frame, index, value))
    }

    pub fn display(&mut self, index: u32, normalized: f64) -> Option<String> {
        let info = self.params.get(index as usize)?;
        self.port.display(index, info, normalized)
    }

    /// See [`ControlPort::sync`].
    pub fn sync(&mut self, index: u32, normalized: f64) {
        if let Some(info) = self.params.get(index as usize) {
            self.port.sync(index, info, normalized);
        }
    }

    pub fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        self.port.save_state()
    }

    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        self.port.load_state(bytes)
    }

    pub fn save_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.port.save_preset(path)
    }

    pub fn load_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.port.load_preset(path)
    }

    /// What changed since the last poll (see [`Notices`]). Call it from
    /// the main thread's idle loop.
    pub fn poll(&mut self) -> Notices {
        self.port.poll()
    }

    /// See [`ControlPort::edits`].
    pub fn drain_edits(&mut self, mut f: impl FnMut(u32, f64)) {
        self.port.edits(&mut f);
    }

    /// Reconfigure this instance's stereo buses on the main thread.
    ///
    /// # Safety
    /// Keep the processor suspended for the entire call.
    pub unsafe fn reconfigure_stereo_outputs(&mut self, count: usize) -> Result<(), String> {
        // SAFETY: forwarded caller contract.
        unsafe { self.port.reconfigure_stereo_outputs(count) }
    }

    /// See [`ControlPort::reactivate`].
    ///
    /// # Safety
    /// Keep the processor suspended for the entire call.
    pub unsafe fn reactivate(&mut self) -> Result<(), String> {
        // SAFETY: forwarded caller contract.
        unsafe { self.port.reactivate() }
    }

    /// See [`ControlPort::editor_owner`]: borrowed, valid while this
    /// controller lives; main thread only.
    pub fn editor_owner(&self) -> Option<EditorOwner> {
        self.port.editor_owner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::test_param;

    struct Fixed;
    impl ControlPort for Fixed {
        fn value(&mut self, _: u32, info: &ParamInfo) -> f64 {
            info.default
        }
    }

    #[test]
    fn indexes_by_name_and_converts_linearly() {
        let params = ["Delay · mix", "gain"]
            .map(|n| ParamInfo::from(test_param(n, -12.0, 12.0)))
            .to_vec();
        let mut c = Controller::new("t".into(), params, Box::new(Fixed));
        assert_eq!(c.param_index("MIX"), Some(0));
        assert_eq!(c.param_index("gain"), Some(1));
        assert_eq!(c.param_index("nope"), None);
        assert_eq!(c.change(5, 1, 6.0), Some(ParamChange::new(5, 1, 0.75)));
        assert_eq!(c.change(5, 9, 6.0), None);
        assert_eq!(c.value(1), Some(-12.0));
    }
}
