//! Playing an amp model: one call puts Replica on a track with a model
//! and/or an impulse response loaded, from any path on disk. A browser
//! drag, a Finder drop, a double-click, the Capture window's Play it and
//! `POST /api/nam` all come here.
//!
//! * A track with no Replica (or `stack`) gets a new Replica insert whose
//!   saved state is Replica's host chunk (models/replica.rs): it opens
//!   with the file loaded at the next plugin sync, on the main thread.
//! * A track that has one: its last Replica is told to load the file,
//!   off the audio thread (Replica's loader) and crossfaded — so dropping
//!   model after model on a track auditions them. The chunk waits in a
//!   queue for the main thread (plugin controls live there) and is taken
//!   at the next poll; it is a plugin edit like a knob turn, not an undo
//!   step.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{lock, Shared, Studio};
use crate::models::replica::{self, Load};
use crate::models::{self, ModelMeta};
use crate::session::Kind;

/// Where a model goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AmpTarget {
    Track(u32),
    /// A new audio track, named after the model.
    NewTrack,
}

/// Where it went.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Placed {
    pub track: u32,
    /// The Replica insert's uid.
    pub uid: u32,
    /// A new Replica (false: the track's own loaded the file).
    pub added: bool,
}

/// Check what is asked to load: a model file and/or a WAV, each there.
fn check(model: Option<&Path>, ir: Option<&Path>) -> Result<(), String> {
    if model.is_none() && ir.is_none() {
        return Err(
            "nothing to load: give a model (.nam, .replica.json) or an impulse response (.wav)"
                .into(),
        );
    }
    if let Some(m) = model {
        if !models::is_model_file(m) {
            return Err(format!(
                "{} is not a model file (.nam or .replica.json)",
                m.display()
            ));
        }
        if !m.is_file() {
            return Err(format!("no model file at {}", m.display()));
        }
    }
    if let Some(i) = ir {
        if !i
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        {
            return Err(format!("{} is not a WAV impulse response", i.display()));
        }
        if !i.is_file() {
            return Err(format!("no impulse response at {}", i.display()));
        }
    }
    Ok(())
}

/// Load `model` and/or `ir` into Replica on `target` (see the module's
/// notes); `stack` adds a new Replica even where the track has one.
pub fn play_amp(
    st: &Shared,
    target: AmpTarget,
    model: Option<&Path>,
    ir: Option<&Path>,
    stack: bool,
) -> Result<Placed, String> {
    check(model, ir)?;
    // The track's name, read before the lock (a header read).
    let title = match (target, model) {
        (AmpTarget::NewTrack, Some(m)) => ModelMeta::read(m).name,
        (AmpTarget::NewTrack, None) => ir
            .and_then(Path::file_stem)
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
        _ => String::new(),
    };
    let mut s = lock(st);
    let plugin = replica::plugin_id(&s.catalog).ok_or(
        "Replica is not installed: install the Bitdepth plugins (Settings → Plugins → Rescan)",
    )?;
    let track = match target {
        AmpTarget::Track(id) => {
            if !s.session.tracks.iter().any(|t| t.id == id) {
                return Err("no such track".into());
            }
            if s.frozen(id) {
                return Err(super::FROZEN.into());
            }
            id
        }
        AmpTarget::NewTrack => {
            let id = s.add(Kind::Audio);
            if let Some(t) = s
                .session
                .tracks
                .iter_mut()
                .find(|t| t.id == id)
                .filter(|_| !title.is_empty())
            {
                t.name.clone_from(&title);
            }
            id
        }
    };
    let ti = s
        .session
        .tracks
        .iter()
        .position(|t| t.id == track)
        .ok_or("no such track")?;
    let existing = if stack {
        None
    } else {
        s.session.tracks[ti]
            .inserts
            .iter()
            .rev()
            .find(|i| replica::is_replica(i, &s.catalog))
            .map(|i| i.uid)
    };
    let bytes = replica::chunk(&Load { model, ir });
    let placed = match existing {
        Some(uid) => {
            s.plugin_states.push((uid, bytes));
            s.apply_plugin_states();
            Placed {
                track,
                uid,
                added: false,
            }
        }
        None => {
            let uid = s.push_insert(ti, &plugin, bytes, "Add amp model")?;
            Placed {
                track,
                uid,
                added: true,
            }
        }
    };
    s.selected = Some(track);
    Ok(placed)
}

/// Whether track `id` has a Replica (an IR dropped on it loads there).
pub fn has_replica(st: &Shared, id: u32) -> bool {
    let s = lock(st);
    s.session
        .tracks
        .iter()
        .filter(|t| t.id == id)
        .flat_map(|t| t.inserts.iter())
        .any(|i| replica::is_replica(i, &s.catalog))
}

impl Studio {
    /// Hand each loaded plugin the state chunks asked for, if this is the
    /// main thread. A chunk for a plugin not open yet waits (while its
    /// insert is in the session).
    pub(super) fn apply_plugin_states(&mut self) {
        if self.plugin_states.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else {
            return;
        };
        let mut waiting = Vec::new();
        let mut applied = false;
        for (uid, bytes) in std::mem::take(&mut self.plugin_states) {
            match host.plugin_mut(uid) {
                // Laid over the plugin's current state, so its knobs keep
                // their values (a chunk that never mentions a knob resets it).
                Some(p) => match p
                    .control
                    .save_state()
                    .map(|current| replica::over(&current, &bytes))
                    .and_then(|merged| p.control.load_state(&merged))
                {
                    Ok(()) => applied = true,
                    Err(e) => self.notices.fail(
                        super::notice::Domain::Plugin,
                        format!("the plugin did not take the file: {e}"),
                    ),
                },
                None if self
                    .session
                    .tracks
                    .iter()
                    .any(|t| t.inserts.iter().any(|i| i.uid == uid)) =>
                {
                    waiting.push((uid, bytes))
                }
                None => {}
            }
        }
        self.plugin_states = waiting;
        if applied {
            self.save();
        }
    }
}

/// The extra folders the Amp models place reads (beside the built-in ones).
pub fn model_folders(st: &Shared) -> Vec<PathBuf> {
    lock(st).prefs.model_folders.clone()
}

pub fn set_model_folders(st: &Shared, folders: Vec<PathBuf>) -> Result<(), String> {
    let mut s = lock(st);
    s.prefs.model_folders = folders;
    s.prefs.save()
}

/// Every model Bloom can find, described, and the responses in the model folders
/// (the folders are read without holding the studio).
pub fn model_listing(st: &Shared) -> models::Listing {
    let added = model_folders(st);
    models::library::listing(
        &crate::projects::home(),
        &crate::projects::captures(),
        &added,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use bitdepth_plugins::{Format, PluginId, PluginInfo};

    /// A studio whose catalog has a (pretend) Replica and one audio track.
    fn studio(name: &str) -> (Shared, PathBuf) {
        let dir = crate::projects::scratch(name);
        let mut s = Studio::empty(dir.clone());
        let replica = PluginInfo {
            id: PluginId::Bundle("/P/BitdepthReplica.vst3".into()),
            name: "BitdepthReplica".into(),
            vendor: "Bitdepth Audio".into(),
            format: Format::Vst3,
            kind: bitdepth_plugins::Kind::Effect,
        };
        s.catalog = Arc::new(vec![replica]);
        s.add(Kind::Audio);
        (Arc::new(Mutex::new(s)), dir)
    }

    fn nam(dir: &Path) -> PathBuf {
        let p = dir.join("Plexi Crunch.nam");
        let doc = serde_json::json!({"version": "0.5.4", "metadata": {"name": "Plexi Crunch", "gear_type": "amp"}, "architecture": "LSTM", "config": {"hidden_size": 4, "num_layers": 1}, "weights": [0.0], "sample_rate": 48000});
        std::fs::write(&p, doc.to_string()).unwrap();
        p
    }

    #[test]
    fn a_model_adds_replica_with_the_model_in_its_state_then_reloads_it() {
        let (st, dir) = studio("amp-add");
        let model = nam(&dir);
        let first = play_amp(&st, AmpTarget::Track(1), Some(&model), None, false).unwrap();
        assert_eq!((first.track, first.added), (1, true));
        {
            let s = lock(&st);
            let ins = &s.session.tracks[0].inserts[0];
            assert_eq!(
                (ins.uid, ins.name.as_str(), ins.plugin.as_str()),
                (first.uid, "Replica", "/P/BitdepthReplica.vst3")
            );
            assert_eq!(
                *ins.state,
                replica::chunk(&Load {
                    model: Some(&model),
                    ir: None
                }),
                "it opens with the model"
            );
            assert_eq!(s.history.can_undo(), Some("Add amp model"));
        }
        // A second model on the same track loads into the same Replica
        // (queued for the main thread: no plugin is loaded in a test).
        let other = dir.join("Other.nam");
        std::fs::copy(&model, &other).unwrap();
        let again = play_amp(&st, AmpTarget::Track(1), Some(&other), None, false).unwrap();
        assert_eq!((again.uid, again.added), (first.uid, false));
        assert_eq!(
            lock(&st).plugin_states,
            vec![(
                first.uid,
                replica::chunk(&Load {
                    model: Some(&other),
                    ir: None
                })
            )]
        );
        assert!(has_replica(&st, 1));
        // Stacking adds a second Replica.
        let stacked = play_amp(&st, AmpTarget::Track(1), Some(&other), None, true).unwrap();
        assert!(stacked.added && stacked.uid != first.uid);
        assert_eq!(lock(&st).tracks()[0].inserts.len(), 2);
    }

    #[test]
    fn a_model_dropped_in_empty_space_gets_a_track_named_after_it() {
        let (st, dir) = studio("amp-new");
        let model = nam(&dir);
        let p = play_amp(&st, AmpTarget::NewTrack, Some(&model), None, false).unwrap();
        let s = lock(&st);
        let t = s.session.tracks.iter().find(|t| t.id == p.track).unwrap();
        assert_eq!(
            (t.name.as_str(), t.inserts.len(), s.selected),
            ("Plexi Crunch", 1, Some(p.track))
        );
    }

    #[test]
    fn what_cannot_load_is_refused_before_anything_changes() {
        let (st, dir) = studio("amp-refuse");
        assert!(play_amp(&st, AmpTarget::Track(1), None, None, false).is_err());
        assert!(play_amp(
            &st,
            AmpTarget::Track(1),
            Some(&dir.join("gone.nam")),
            None,
            false
        )
        .is_err());
        assert!(play_amp(
            &st,
            AmpTarget::Track(1),
            Some(&dir.join("x.txt")),
            None,
            false
        )
        .is_err());
        assert!(play_amp(&st, AmpTarget::Track(9), Some(&nam(&dir)), None, false).is_err());
        lock(&st).catalog = Arc::new(Vec::new());
        assert!(
            play_amp(&st, AmpTarget::Track(1), Some(&nam(&dir)), None, false)
                .unwrap_err()
                .contains("not installed")
        );
        assert!(lock(&st).tracks()[0].inserts.is_empty());
    }
}
