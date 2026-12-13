//! Three per-track memories of the actual plugin chain. A scene refers to
//! particular insert instances, so replacing a plugin with another copy
//! never applies the old plugin's state to the new one.

use std::sync::Arc;

use super::{lock, Shared, Studio, FROZEN};
use crate::session::{Insert, SCENE_NAMES};

fn scene_track(studio: &Studio, track: u32, slot: usize) -> Result<usize, String> {
    if slot >= SCENE_NAMES.len() {
        return Err("Unknown scene".into());
    }
    if studio.activity.is_rendering() {
        return Err("Wait for the render to finish before editing effects".into());
    }
    let index = studio
        .session
        .tracks
        .iter()
        .position(|t| t.id == track)
        .ok_or("No such track")?;
    let track = &studio.session.tracks[index];
    if track.frozen.is_some() {
        return Err(FROZEN.into());
    }
    if track.inserts.is_empty() {
        return Err("Add a plugin to this track before using a scene".into());
    }
    Ok(index)
}

fn same_chain(current: &[Insert], saved: &[Insert]) -> bool {
    current.len() == saved.len()
        && current
            .iter()
            .zip(saved)
            .all(|(a, b)| a.uid == b.uid && a.plugin == b.plugin)
}

/// Capture the live sound before either storing it or changing it. A
/// plugin without an opaque state can still recall its writable parameters.
fn capture(studio: &mut Studio, index: usize) -> Result<Vec<Insert>, String> {
    let host = studio
        .plugins
        .get()
        .ok_or("Open the effects editor to use scenes")?;
    let mut chain = studio.session.tracks[index].inserts.clone();
    for insert in &mut chain {
        let plugin = host
            .plugin_mut(insert.uid)
            .ok_or_else(|| format!("{} must be loaded to use this scene", insert.name))?;
        if !plugin.capture(insert) && !insert.state.is_empty() {
            return Err(format!(
                "Could not read the current state of {}",
                insert.name
            ));
        }
        if insert.state.is_empty() {
            for i in 0..plugin.control.params().len() {
                let info = &plugin.control.params()[i];
                if info.read_only {
                    continue;
                }
                let id = info.id.0;
                let value = plugin
                    .control
                    .value(i as u32)
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| format!("Could not read a parameter of {}", insert.name))?;
                insert.values.insert(id, value);
            }
        }
    }
    Ok(chain)
}

/// Store or explicitly replace a scene with this track's current sound.
pub fn store_scene(st: &Shared, track: u32, slot: usize) -> Result<(), String> {
    let mut studio = lock(st);
    let index = scene_track(&studio, track, slot)?;
    let chain = capture(&mut studio, index)?;
    let track = &studio.session.tracks[index];
    if track.last_scene == Some(slot) && track.fx_scenes[slot].as_deref() == Some(&chain) {
        return Ok(());
    }
    studio.session.tracks[index].inserts.clone_from(&chain);
    studio.checkpoint("Store effects scene", None);
    let track = &mut studio.session.tracks[index];
    track.fx_scenes[slot] = Some(Arc::new(chain));
    track.last_scene = Some(slot);
    studio.save();
    Ok(())
}

/// Restore a stored scene as a single undo step. Validate every identity
/// and collect rollback states before asking the first live plugin to load.
pub fn recall_scene(st: &Shared, track: u32, slot: usize) -> Result<(), String> {
    let mut studio = lock(st);
    let index = scene_track(&studio, track, slot)?;
    let target = &studio.session.tracks[index];
    let scene = target.fx_scenes[slot]
        .clone()
        .ok_or("Store this scene first")?;
    if !same_chain(&target.inserts, &scene) {
        return Err(
            "The insert chain has changed. Restore its original order or store a new scene.".into(),
        );
    }
    let before = capture(&mut studio, index)?;
    if studio.session.tracks[index].last_scene == Some(slot) && before == *scene {
        return Ok(());
    }
    let routing_changed = before
        .iter()
        .zip(scene.iter())
        .any(|(a, b)| a.bypass != b.bypass);
    let host = studio
        .plugins
        .get()
        .expect("capture checked the main thread");
    for (old, saved) in before.iter().zip(scene.iter()) {
        if old.state != saved.state || old.values != saved.values {
            host.plugin(saved.uid)
                .ok_or_else(|| format!("{} is not loaded", saved.name))?
                .check_restore(saved)
                .map_err(|e| format!("Could not recall {}: {e}", saved.name))?;
        }
    }
    let mut touched = Vec::new();
    for (i, (old, saved)) in before.iter().zip(scene.iter()).enumerate() {
        if old.state == saved.state && old.values == saved.values {
            continue;
        }
        touched.push(i);
        if let Err(e) = host
            .plugin_mut(old.uid)
            .expect("capture checked this insert")
            .restore(saved)
        {
            let mut message = format!("Could not recall {}: {e}", saved.name);
            let mut rollback_failed = false;
            for i in touched.into_iter().rev() {
                let previous = &before[i];
                if let Err(e) = host
                    .plugin_mut(previous.uid)
                    .unwrap()
                    .restore(previous)
                {
                    rollback_failed = true;
                    message.push_str(&format!(". Could not restore {}: {e}", previous.name));
                }
            }
            if rollback_failed {
                studio.session.tracks[index].inserts = before;
                studio.checkpoint_with(
                    "Recall effects scene",
                    None,
                    super::history::RestorePolicy::SceneRecall,
                );
                // Keep the partial live result in sync with the session and
                // retain the original as the undo step if a third-party plugin
                // refuses both the scene state and its own previous state.
                studio.capture_plugins();
                studio.save();
            }
            return Err(message);
        }
    }
    // Retain the pre-recall state of plugins that expose only parameters for undo.
    studio.session.tracks[index].inserts = before;
    studio.checkpoint_with(
        "Recall effects scene",
        None,
        super::history::RestorePolicy::SceneRecall,
    );
    let track = &mut studio.session.tracks[index];
    for (insert, saved) in track.inserts.iter_mut().zip(scene.iter()) {
        insert.state.clone_from(&saved.state);
        insert.values.clone_from(&saved.values);
        insert.bypass = saved.bypass;
    }
    track.last_scene = Some(slot);
    studio.save();
    if routing_changed {
        studio.rebuild();
        studio.push_faders();
        studio.publish();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Track;
    use serde_json::json;

    fn insert(uid: u32, plugin: &str) -> Insert {
        serde_json::from_value(json!({ "uid": uid, "plugin": plugin, "name": "FX" })).unwrap()
    }

    #[test]
    fn matching_requires_the_same_instances_in_signal_order() {
        let a = insert(2, "repeat");
        let b = insert(3, "repeat");
        let chain = vec![a.clone(), b.clone()];
        assert!(same_chain(&chain, &chain));
        assert!(!same_chain(&chain, &[b.clone(), a.clone()]));
        assert!(!same_chain(&chain, &[a.clone(), insert(3, "new")]));
        assert!(!same_chain(&chain, &[a.clone(), insert(4, "repeat")]));
        assert!(!same_chain(&chain, &[a]));
    }

    #[test]
    fn old_tracks_open_with_empty_slots_and_populated_scenes_round_trip() {
        let mut track: Track =
            serde_json::from_value(json!({ "id": 7, "kind": "return", "name": "Verb" })).unwrap();
        assert!(track.fx_scenes.iter().all(Option::is_none));
        assert!(!serde_json::to_value(&track)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("fx_scenes"));
        let mut fx = insert(2, "verb");
        fx.state = vec![5, 19, 20].into();
        fx.bypass = true;
        track.fx_scenes[1] = Some(Arc::new(vec![fx.clone()]));
        track.last_scene = Some(1);
        let restored: Track =
            serde_json::from_value(serde_json::to_value(&track).unwrap()).unwrap();
        assert_eq!(restored.fx_scenes[1].as_deref().unwrap(), &[fx]);
        assert_eq!(restored.last_scene, Some(1));
    }
}
