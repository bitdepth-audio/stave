//! Studio bridge for atomic script transactions: snapshots session state
//! without holding the studio mutex during script execution, and commits all
//! staged changes in a single undo checkpoint and engine rebuild.

use std::collections::HashMap;
use std::sync::Arc;

use super::{lock, Shared};
use crate::channel_strip::Master;
use crate::session::{Tracks, Transport};

/// Read-only snapshot of `Studio` taken at the start of a script run.
pub(crate) struct ScriptBase {
    pub revision: u64,
    pub busy: &'static str,
    pub folder: String,
    pub tracks: Tracks,
    pub transport: Transport,
    pub main_db: f32,
    pub main_strip: Master,
    pub next: u32,
    pub next_clip: u32,
    pub selected: Option<u32>,
    pub catalog: Arc<Vec<bitdepth_plugins::PluginInfo>>,
    pub media_seconds: HashMap<String, f64>,
    pub playhead_beat: f64,
}

/// Staged session changes ready to commit atomically into `Studio`.
pub(crate) struct ScriptCommit {
    pub base_revision: u64,
    pub session_changed: bool,
    pub tracks: Tracks,
    pub transport: Transport,
    pub main_db: f32,
    pub main_strip: Master,
    pub next: u32,
    pub next_clip: u32,
    pub selected: Option<u32>,
    pub located_beat: Option<f64>,
    pub presets: Vec<(u32, usize)>,
    pub plugin_params: Vec<(u32, u32, f64)>,
}

pub(crate) fn begin_script(st: &Shared) -> ScriptBase {
    let s = lock(st);
    let media_seconds = s
        .media
        .iter()
        .map(|(k, m)| (k.clone(), m.seconds))
        .collect();
    ScriptBase {
        revision: s.revision,
        busy: s.activity.as_str(),
        folder: s.dir.display().to_string(),
        tracks: s.session.tracks.clone(),
        transport: s.session.transport.clone(),
        main_db: s.session.main_db,
        main_strip: s.session.main_strip,
        next: s.session.next,
        next_clip: s.session.next_clip,
        selected: s.selected,
        catalog: s.catalog.clone(),
        media_seconds,
        playhead_beat: s.beat(),
    }
}

pub(crate) fn commit_script(st: &Shared, c: ScriptCommit) -> Result<bool, String> {
    if !c.session_changed
        && c.located_beat.is_none()
        && c.presets.is_empty()
        && c.plugin_params.is_empty()
        && lock(st).selected == c.selected
    {
        return Ok(false);
    }
    let mut s = lock(st);
    if s.revision != c.base_revision {
        return Err("the session changed while the script was running; retry the script".into());
    }
    crate::session::groups::check(&c.tracks)
        .map_err(|e| format!("the script left the groups broken: {e}"))?;
    if s.activity.blocks_edit() {
        return Err(format!(
            "cannot apply script mutations while Bloom is {}",
            s.activity.as_str()
        ));
    }
    if c.session_changed {
        s.checkpoint("Run script", None);
    }
    let tempo_or_transport_changed = s.session.transport != c.transport;
    s.session.tracks = c.tracks;
    s.session.transport = c.transport;
    s.session.main_db = c.main_db;
    s.session.main_strip = c.main_strip;
    s.session.next = c.next;
    s.session.next_clip = c.next_clip;
    s.selected = c.selected;
    for (uid, preset) in c.presets {
        s.presets.push((uid, preset));
    }
    for (uid, index, val) in c.plugin_params {
        s.views.sets.push((uid, index, val));
    }
    if let Some(beat) = c.located_beat {
        let at = s.session.transport.seconds(beat.max(0.0));
        if let Some(rig) = s.rig.as_mut() {
            rig.locate(at);
        }
    }
    if tempo_or_transport_changed {
        s.sync_transport();
    }
    if c.session_changed {
        s.load_media();
        s.rebuild();
        s.push_faders();
        s.publish();
        s.apply_presets();
        s.serve_plugin_views();
        s.save();
    } else {
        s.apply_presets();
        s.serve_plugin_views();
        if c.located_beat.is_some() {
            s.save();
        } else {
            s.notify();
        }
    }
    Ok(true)
}

/// Open a project folder directly in memory without opening an audio device
/// (used by `bitdepth script --project DIR` when no Bloom server is running).
pub fn open_offline(dir: std::path::PathBuf) -> Result<Shared, String> {
    let file = super::project::given_project(&dir)?;
    let fresh = file.tracks.is_empty() && file.next <= 1;
    let mut s = super::Studio::empty(dir);
    s.adopt(file);
    if fresh {
        s.add(crate::session::Kind::Return);
        s.add(crate::session::Kind::Return);
        s.selected = None;
    }
    s.history = Default::default();
    s.load_media();
    Ok(Arc::new(std::sync::Mutex::new(s)))
}

/// Persist the session to `session.json` after a standalone CLI script run.
pub fn save_offline(st: &Shared) -> Result<(), String> {
    lock(st).save_project()
}
