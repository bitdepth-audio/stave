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
    fn track_index(&self, track: u32) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == track)
    }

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
        let name = if bitdepth { p.name.strip_prefix("Bitdepth").filter(|n| !n.is_empty()).unwrap_or(&p.name).trim().to_string() } else { p.name.clone() };
        if bitdepth && (p.format != Format::Vst3 && s.catalog.iter().any(|q| q.is_bitdepth() && q.name == p.name && q.format == Format::Vst3)) {
            continue;
        }
        let format = match p.format {
            Format::Vst3 => "VST3",
            Format::Clap => "CLAP",
            Format::AudioUnit => "AU",
        };
        let instrument = p.kind == bitdepth_plugins::Kind::Instrument;
        out.push(Installed { id: p.id.to_string(), name, vendor: p.vendor.clone(), format: format.into(), bitdepth, instrument });
    }
    out
}

/// Put plugin `id` at the end of `track`'s chain; returns the insert's uid.
pub fn add_insert(st: &Shared, track: u32, id: &str) -> Result<u32, String> {
    let mut s = crate::studio::lock(st);
    let ti = s.track_index(track).ok_or("no such track")?;
    if s.frozen(track) {
        return Err(super::FROZEN.into());
    }
    s.push_insert(ti, id, Vec::new(), "Add plugin")
}

impl Studio {
    /// Put plugin `id` at the end of track `ti`'s chain, opening with
    /// `state` (empty: its defaults), as undo step `label`; the insert's uid.
    pub(super) fn push_insert(&mut self, ti: usize, id: &str, state: Vec<u8>, label: &'static str) -> Result<u32, String> {
        let (name, vendor) = {
            let p = self.catalog.iter().find(|p| p.id.to_string() == id).ok_or("that plugin is not installed")?;
            let name = if p.is_bitdepth() { p.name.strip_prefix("Bitdepth").filter(|n| !n.is_empty()).unwrap_or(&p.name).trim() } else { &p.name };
            (name.to_string(), p.vendor.clone())
        };
        self.checkpoint(label, None);
        let uid = self.next;
        self.next += 1;
        self.tracks[ti].inserts.push(Insert { uid, plugin: id.to_string(), name, vendor, bypass: false, state });
        self.inserts_changed();
        Ok(uid)
    }
}

/// Take insert `uid` out of its track.
pub fn remove_insert(st: &Shared, uid: u32) {
    let mut s = crate::studio::lock(st);
    if !s.tracks.iter().any(|t| t.frozen.is_none() && t.inserts.iter().any(|i| i.uid == uid)) {
        return;
    }
    s.checkpoint("Remove plugin", None);
    for t in &mut s.tracks {
        t.inserts.retain(|i| i.uid != uid);
        t.automation.retain(|e| !matches!(e.param, crate::automation::Param::Plugin { insert, .. } if insert == uid));
        t.lanes.retain(|p| !matches!(p, crate::automation::Param::Plugin { insert, .. } if *insert == uid));
    }
    s.inserts_changed();
}

/// Bypass insert `uid` (it stays loaded) or bring it back.
pub fn toggle_bypass(st: &Shared, uid: u32) {
    let mut s = crate::studio::lock(st);
    if !s.tracks.iter().any(|t| t.frozen.is_none() && t.inserts.iter().any(|i| i.uid == uid)) {
        return;
    }
    s.checkpoint("Bypass plugin", None);
    for i in s.tracks.iter_mut().flat_map(|t| t.inserts.iter_mut()).filter(|i| i.uid == uid) {
        i.bypass = !i.bypass;
    }
    s.inserts_changed();
}

/// Record `track` through its plugin chain (print it), or dry.
pub fn set_print(st: &Shared, track: u32, print: bool) {
    super::edit_track(st, track, |t| t.print = print);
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
    crate::studio::lock(st).plugins.get().and_then(|h| h.blocked.just_blocked.take())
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
}

impl Studio {
    /// Apply the presets asked for, if this is the main thread.
    pub(super) fn apply_presets(&mut self) {
        if self.presets.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else { return };
        for (uid, index) in std::mem::take(&mut self.presets) {
            if let Some(p) = host.loaded.get_mut(&uid) {
                p.control.apply_preset(index);
            }
        }
        self.save();
    }
}
