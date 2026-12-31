//! Plugin inserts from the studio's side: adding, removing and bypassing
//! them (each an undo step), printing a track's chain into its takes,
//! and what the window shows of them — the installed plugins (Bitdepth's
//! first), a plugin's parameters and its presets.

use super::{Shared, Studio};
use bitdepth_plugins::Format;

use crate::session::Insert;

/// An installed plugin, as the picker lists it.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Installed {
    /// The catalog id (what an insert stores).
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// VST3, CLAP or AU.
    pub format: String,
    pub bitdepth: bool,
    /// An instrument (plays a MIDI track's notes) rather than an effect.
    pub instrument: bool,
}

impl Studio {
    /// Save, then bring the engine (and the plugins) in line.
    pub(super) fn inserts_changed(&mut self) {
        self.save();
        self.rebuild();
        self.push_faders();
        self.publish();
    }
}

/// The installed plugins: Bitdepth's first (each once, by its own name,
/// as VST3 — the format its presets come through), then the rest by name.
pub fn installed(st: &Shared) -> Vec<Installed> {
    let s = crate::studio::lock(st);
    let mut out: Vec<Installed> = Vec::new();
    for p in s.catalog.iter() {
        let bitdepth = p.is_bitdepth();
        let name = if bitdepth {
            p.name
                .strip_prefix("Bitdepth")
                .filter(|n| !n.is_empty())
                .unwrap_or(&p.name)
                .trim()
                .to_string()
        } else {
            p.name.clone()
        };
        if bitdepth
            && (p.format != Format::Vst3
                && s.catalog
                    .iter()
                    .any(|q| q.is_bitdepth() && q.name == p.name && q.format == Format::Vst3))
        {
            continue;
        }
        let format = match p.format {
            Format::Vst3 => "VST3",
            Format::Clap => "CLAP",
            Format::AudioUnit => "AU",
        };
        let instrument = p.kind == bitdepth_plugins::Kind::Instrument;
        out.push(Installed {
            id: p.id.to_string(),
            name,
            vendor: p.vendor.clone(),
            format: format.into(),
            bitdepth,
            instrument,
        });
    }
    out
}

/// Put plugin `id` at the end of `track`'s chain; returns the insert's uid.
pub fn add_insert(st: &Shared, track: u32, id: &str) -> Result<u32, String> {
    let mut s = crate::studio::lock(st);
    let ti = s.track_index(track)?;
    if s.frozen(track) {
        return Err(super::FROZEN.into());
    }
    if s.session.tracks[ti].split_instrument().is_some() {
        return Err(
            "Add effects to the receiving audio tracks while the instrument has separate outputs"
                .into(),
        );
    }
    s.push_insert(ti, id, Vec::new(), "Add plugin")
}

impl Studio {
    /// Put plugin `id` at the end of track `ti`'s chain, opening with
    /// `state` (empty: its defaults), as undo step `label`; the insert's uid.
    pub(super) fn push_insert(
        &mut self,
        ti: usize,
        id: &str,
        state: Vec<u8>,
        label: &'static str,
    ) -> Result<u32, String> {
        let (name, vendor) = {
            let p = self
                .catalog
                .iter()
                .find(|p| p.id.to_string() == id)
                .ok_or("that plugin is not installed")?;
            let name = if p.is_bitdepth() {
                p.name
                    .strip_prefix("Bitdepth")
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&p.name)
                    .trim()
            } else {
                &p.name
            };
            (name.to_string(), p.vendor.clone())
        };
        self.checkpoint(label, None);
        let uid = self.session.next;
        self.session.next += 1;
        self.session.tracks[ti].inserts.push(Insert {
            uid,
            stereo_outputs: 1,
            plugin: id.to_string(),
            name,
            vendor,
            bypass: false,
            state: state.into(),
            values: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        });
        self.inserts_changed();
        Ok(uid)
    }
}

/// Take insert `uid` out of its track.
pub fn remove_insert(st: &Shared, uid: u32) {
    let mut s = crate::studio::lock(st);
    if !s
        .session
        .tracks
        .iter()
        .any(|t| t.frozen.is_none() && t.inserts.iter().any(|i| i.uid == uid))
    {
        return;
    }
    if s.activity.is_recording()
        && s.session
            .tracks
            .iter()
            .any(|t| t.plugin_input.is_some_and(|p| p.insert == uid))
    {
        return;
    }
    s.checkpoint("Remove plugin", None);
    for t in &mut s.session.tracks {
        if t.plugin_input.is_some_and(|p| p.insert == uid)
            || t.parked_plugin_input.is_some_and(|p| p.input.insert == uid)
        {
            t.disconnect_plugin_input();
        }
        if t.inserts.iter().any(|i| i.uid == uid) {
            t.inserts.retain(|i| i.uid != uid);
        }
        let belongs =
            |p| matches!(p, crate::automation::Param::Plugin { insert, .. } if insert == uid);
        if t.automation.iter().any(|e| belongs(e.param)) {
            t.automation.retain(|e| !belongs(e.param));
        }
        if t.lanes.iter().copied().any(belongs) {
            t.lanes.retain(|p| !belongs(*p));
        }
    }
    s.inserts_changed();
}

/// Bypass insert `uid` (it stays loaded) or bring it back.
pub fn toggle_bypass(st: &Shared, uid: u32) {
    let mut s = crate::studio::lock(st);
    let target = s
        .session
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.frozen.is_none())
        .find_map(|(ti, t)| {
            t.inserts
                .iter()
                .position(|i| i.uid == uid)
                .map(|ii| (ti, ii))
        });
    let Some((ti, ii)) = target else { return };
    s.checkpoint("Bypass plugin", None);
    let insert = &mut s.session.tracks[ti].inserts[ii];
    insert.bypass = !insert.bypass;
    s.inserts_changed();
}

/// Record `track` through its plugin chain (print it), or dry.
pub fn set_print(st: &Shared, track: u32, print: bool) -> Result<(), String> {
    super::edit_track(st, track, |t| t.print = print)
}

/// Let a plugin safe mode blocked load again (it loads at the next rebuild).
pub fn allow_plugin(st: &Shared, plugin: &str) {
    let mut s = crate::studio::lock(st);
    if let Some(h) = s.plugins.get() {
        h.blocked.allow(plugin);
    }
    s.rebuild();
}

/// The plugin safe mode blocked at this launch, once.
pub fn just_blocked(st: &Shared) -> Option<String> {
    crate::studio::lock(st)
        .plugins
        .get()
        .and_then(|h| h.blocked.just_blocked.take())
}

/// What insert `uid`'s own editor opens from (main thread).
pub fn editor_owner(st: &Shared, uid: u32) -> Option<bitdepth_plugins::EditorOwner> {
    crate::studio::lock(st).plugins.get()?.editor_owner(uid)
}

/// Apply preset `index` of insert `uid` (off the main thread, at the next
/// poll there); the plugin's state is saved after.
pub fn apply_plugin_preset(st: &Shared, uid: u32, index: usize) {
    let mut s = crate::studio::lock(st);
    s.presets.push((uid, index));
    s.apply_presets();
    if !s.presets.is_empty() {
        s.notify();
    }
}

/// Queue a file preset for the main thread. The VST3 controller cannot be
/// touched from the HTTP worker; the next studio poll applies the load.
pub fn load_plugin_preset(st: &Shared, uid: u32, path: std::path::PathBuf) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    if !s.has_insert(uid) {
        return Err(format!("plugin insert {uid} no longer exists"));
    }
    s.plugin_preset_loads.push((uid, path));
    s.notify();
    Ok(())
}

/// Save the selected insert's current VST3 state to a `.vstpreset` file.
/// This runs from the UI thread, which owns the plug-in control.
pub fn save_plugin_preset(st: &Shared, uid: u32, path: &std::path::Path) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let result = {
        let host = s
            .plugins
            .get()
            .ok_or("plugin controls are not available yet")?;
        host.plugin_mut(uid)
            .ok_or_else(|| format!("plugin insert {uid} is not loaded"))?
            .control
            .save_preset(path)
    };
    if let Err(e) = &result {
        s.notices.fail(super::notice::Domain::Plugin, e.clone());
    }
    result
}

impl Studio {
    pub(super) fn apply_plugin_preset_loads(&mut self) {
        if self.plugin_preset_loads.is_empty() {
            return;
        }
        let requests = std::mem::take(&mut self.plugin_preset_loads);
        let mut applied = false;
        for (uid, path) in requests {
            let result = match self.plugins.get() {
                Some(host) => host
                    .plugin_mut(uid)
                    .ok_or_else(|| format!("plugin {uid} is not loaded"))
                    .and_then(|p| p.control.load_preset(&path)),
                None => Err("plugin controls are not available yet".into()),
            };
            if let Err(e) = result {
                self.notices.fail(
                    super::notice::Domain::Plugin,
                    format!("could not load {}: {e}", path.display()),
                );
                continue;
            }
            if self
                .session
                .tracks
                .iter()
                .any(|t| t.inserts.iter().any(|i| i.uid == uid))
            {
                self.checkpoint("Load plugin preset", None);
                let (plugins, session) = (&mut self.plugins, &mut self.session);
                if let (Some(host), Some(insert)) = (
                    plugins.get(),
                    session
                        .tracks
                        .iter_mut()
                        .flat_map(|t| t.inserts.iter_mut())
                        .find(|i| i.uid == uid),
                ) {
                    if let Some(plugin) = host.plugin_mut(uid) {
                        plugin.capture(insert);
                    }
                }
                applied = true;
            }
        }
        if applied {
            self.save();
        }
    }
}

impl Studio {
    /// Apply the presets asked for, if this is the main thread.
    pub(super) fn apply_presets(&mut self) {
        if self.presets.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else {
            return;
        };
        for (uid, index) in std::mem::take(&mut self.presets) {
            if let Some(p) = host.plugin_mut(uid) {
                p.control.apply_preset(index);
            }
        }
        self.save();
    }
}

/// One host-visible parameter of the selected insert. Its control position
/// stays normalized; its readout uses the plugin's own taper and units.
#[derive(Debug, serde::Serialize)]
pub struct InsertParameter {
    pub index: u32,
    pub name: String,
    pub value: f64,
    pub display: String,
    pub default: f64,
    /// Number of intervals between discrete positions, or zero for continuous.
    pub steps: u32,
    pub read_only: bool,
}

#[cfg(test)]
pub fn insert_parameters(
    st: &Shared,
    track: u32,
    uid: u32,
) -> Result<Vec<InsertParameter>, String> {
    let indices = {
        let mut studio = crate::studio::lock(st);
        let host = studio
            .plugins
            .get()
            .ok_or("Plugin host is on the DAW window thread")?;
        host.plugin(uid)
            .ok_or("The plugin is not loaded")?
            .labels
            .visible_params
            .clone()
    };
    parameter_rows(st, track, uid, &indices)
}

/// Query the controls on screen. A large instrument can expose thousands of
/// parameters; formatting calls go into plugin code and run on the UI thread.
pub fn parameter_rows(
    st: &Shared,
    track: u32,
    uid: u32,
    indices: &[u32],
) -> Result<Vec<InsertParameter>, String> {
    let mut s = crate::studio::lock(st);
    if !s
        .session
        .tracks
        .iter()
        .any(|t| t.id == track && t.inserts.iter().any(|i| i.uid == uid))
    {
        return Err("This insert is no longer on the selected track".into());
    }
    let host = s
        .plugins
        .get()
        .ok_or("Open the effects editor on the DAW window")?;
    let control = &mut host
        .plugin_mut(uid)
        .ok_or("The plugin is not loaded")?
        .control;
    let mut rows = Vec::with_capacity(indices.len());
    for &index in indices {
        let i = index as usize;
        let info = control.params().get(i).ok_or("No such parameter")?;
        if info.flags.hidden {
            continue;
        }
        let steps = info.step_count.saturating_sub(1);
        let (name, unit, read_only) = (
            info.name.clone(),
            info.unit.trim().to_owned(),
            info.read_only,
        );
        let default = control
            .default_value(index)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let value = control
            .value(index)
            .filter(|v| v.is_finite())
            .unwrap_or(default);
        let mut display = control
            .display(index, value)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let info = &control.params()[i];
                let step = (value * f64::from(steps)).round() as usize;
                if let Some(label) = info.step_names.get(step).filter(|s| !s.is_empty()) {
                    return label.clone();
                }
                let plain = control.plain_value(index, value).unwrap_or(value);
                format!("{plain:.4}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            });
        if !unit.is_empty()
            && !display
                .trim_end()
                .to_lowercase()
                .ends_with(&unit.to_lowercase())
        {
            display.push(' ');
            display.push_str(&unit);
        }
        rows.push(InsertParameter {
            index,
            name,
            value,
            display,
            default,
            steps,
            read_only,
        });
    }
    Ok(rows)
}

/// Move a real control. The rack and the plugin editor share the component,
/// and the audio thread receives the value at its next block boundary.
pub fn set_insert_parameter(
    st: &Shared,
    track: u32,
    uid: u32,
    index: u32,
    value: f64,
) -> Result<(), String> {
    use crate::automation::Param;

    let mut s = crate::studio::lock(st);
    let ti = s.track_index(track)?;
    let ii = s.session.tracks[ti]
        .inserts
        .iter()
        .position(|i| i.uid == uid)
        .ok_or("This insert is no longer on the selected track")?;
    if s.frozen(track) {
        return Err(super::FROZEN.into());
    }
    if s.activity.is_rendering() {
        return Err("Wait for the render to finish before editing its effects".into());
    }
    if !value.is_finite() {
        return Err("Parameter value must be finite".into());
    }
    let param = Param::Plugin { insert: uid, index };
    let key = super::history::key((track, param));
    let armed = s.auto_arm && s.activity.is_transport();
    let s = &mut *s;
    let plugin = s
        .plugins
        .get()
        .ok_or("Open the effects editor on the DAW window")?
        .plugin_mut(uid)
        .ok_or("The plugin is not loaded")?;
    let control = &mut plugin.control;
    let info = control
        .params()
        .get(index as usize)
        .ok_or("No such parameter")?;
    if info.read_only {
        return Err("The plugin reports this parameter as read-only".into());
    }
    if !control.can_queue_edits(1) {
        return Err("The plugin's parameter queue is full".into());
    }
    let record = armed && !info.flags.non_automatable && (index as usize) < plugin.lanes.len();
    let id = info.id.0;
    let intervals = f64::from(info.step_count.saturating_sub(1));
    let mut value = value.clamp(0.0, 1.0);
    if intervals > 0.0 {
        value = (value * intervals).round() / intervals;
    }
    let before = control
        .value(index)
        .ok_or("The plugin could not read the parameter")?;
    // Include the actual starting value in the first undo step even when
    // the component does not implement saving state.
    s.session.tracks[ti].inserts[ii].values.insert(id, before);
    if record {
        s.write(track, param, value as f32);
    } else {
        s.checkpoint_with(
            "Change effect parameter",
            Some(key),
            super::history::RestorePolicy::ValuesOnly,
        );
        if let Some(e) = s.session.tracks[ti]
            .automation
            .iter_mut()
            .find(|e| e.param == param && e.plays())
        {
            e.enabled = false;
            s.publish();
        }
    }
    let control = &mut s
        .plugins
        .get()
        .expect("owner thread checked")
        .plugin_mut(uid)
        .expect("loaded insert checked")
        .control;
    if !control.set_value(index, value) {
        return Err("The plugin refused the parameter change".into());
    }
    s.session.tracks[ti].inserts[ii].values.insert(id, value);
    s.save();
    Ok(())
}
