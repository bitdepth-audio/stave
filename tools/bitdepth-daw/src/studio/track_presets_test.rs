//! Track presets on a studio whose catalog holds (pretend) Bitdepth
//! plugins: no plugin loads in a test, so the presets stay queued.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bitdepth_plugins::{Format, PluginId, PluginInfo};

use super::track_presets::{preset_index, Named};
use super::*;

fn bitdepth(name: &str, format: Format, kind: bitdepth_plugins::Kind) -> PluginInfo {
    let ext = match format {
        Format::Vst3 => "vst3",
        Format::Clap => "clap",
        Format::AudioUnit => "component",
    };
    PluginInfo {
        id: PluginId::Bundle(format!("/P/Bitdepth{name}.{ext}").into()),
        name: format!("Bitdepth{name}"),
        vendor: "Bitdepth Audio".into(),
        format,
        kind,
    }
}

/// A studio with Alnico (CLAP listed before its VST3), Anvil and Tolex
/// installed, less `without`, and one audio track (id 1) selected.
fn studio(name: &str, without: &str) -> (Shared, PathBuf) {
    use bitdepth_plugins::Kind::{Effect, Instrument};
    let dir = crate::projects::scratch(name);
    let mut s = Studio::empty(dir.clone());
    s.catalog = Arc::new(
        [
            bitdepth("Alnico", Format::Clap, Instrument),
            bitdepth("Alnico", Format::Vst3, Instrument),
            bitdepth("Anvil", Format::Vst3, Effect),
            bitdepth("Tolex", Format::Vst3, Effect),
        ]
        .into_iter()
        .filter(|p| p.name != format!("Bitdepth{without}"))
        .collect(),
    );
    s.add(Kind::Audio);
    (Arc::new(Mutex::new(s)), dir)
}

fn chain(st: &Shared, track: u32) -> Vec<(String, String)> {
    let s = lock(st);
    let t = s.session.tracks.iter().find(|t| t.id == track).unwrap();
    t.inserts
        .iter()
        .map(|i| (i.name.clone(), i.plugin.clone()))
        .collect()
}

#[test]
fn guitar_rig_is_alnico_anvil_tolex_on_a_new_midi_track_in_one_undo_step() {
    let (st, _dir) = studio("track-preset-guitar", "");
    let before = lock(&st).session.tracks.len();
    let track = add_track_preset(&st, "guitar rig").unwrap();
    assert_eq!(
        chain(&st, track),
        [
            ("Alnico".into(), "/P/BitdepthAlnico.vst3".into()),
            ("Anvil".into(), "/P/BitdepthAnvil.vst3".into()),
            ("Tolex".into(), "/P/BitdepthTolex.vst3".into()),
        ],
        "in order, each by its VST3 (the format its presets come through)"
    );
    {
        let s = lock(&st);
        let t = s.session.tracks.iter().find(|t| t.id == track).unwrap();
        assert_eq!((t.kind, t.name.as_str()), (Kind::Midi, "Guitar Rig"));
        assert_eq!(s.selected, Some(track));
        let uids: Vec<u32> = t.inserts.iter().map(|i| i.uid).collect();
        assert_eq!(
            s.named_presets,
            vec![
                Named {
                    uid: uids[0],
                    plugin: "Alnico",
                    preset: "BRIDGE HUMBUCKER"
                },
                Named {
                    uid: uids[1],
                    plugin: "Anvil",
                    preset: "CLASSIC"
                },
                Named {
                    uid: uids[2],
                    plugin: "Tolex",
                    preset: "PLEXI SHRED"
                },
            ],
            "each preset waits for its plugin to open"
        );
        assert_eq!(s.history.can_undo(), Some("Add track preset"));
    }
    undo(&st).unwrap();
    let s = lock(&st);
    assert_eq!(s.session.tracks.len(), before, "one undo takes it all away");
    assert_eq!(s.history.can_undo(), Some("Add track"));
}

#[test]
fn bass_rig_is_alnico_on_bass_4_finger_into_tolex() {
    let (st, _dir) = studio("track-preset-bass", "");
    let track = add_track_preset(&st, "Bass Rig").unwrap();
    assert_eq!(
        chain(&st, track)
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>(),
        ["Alnico", "Tolex"]
    );
    let s = lock(&st);
    let presets: Vec<_> = s.named_presets.iter().map(|n| n.preset).collect();
    assert_eq!(presets, ["BASS 4 FINGER", "INIT"]);
}

#[test]
fn a_missing_plugin_refuses_the_preset_and_adds_nothing() {
    let (st, _dir) = studio("track-preset-missing", "Anvil");
    let before = lock(&st).session.clone();
    let e = add_track_preset(&st, "Guitar Rig").unwrap_err();
    assert!(e.starts_with("Anvil is not installed"), "{e}");
    let s = lock(&st);
    assert_eq!(s.session.tracks.len(), before.tracks.len());
    assert_eq!(s.session.next, before.next);
    assert!(s.named_presets.is_empty());
    assert_eq!(s.history.can_undo(), Some("Add track"), "no undo step");
    drop(s);
    // The Bass Rig needs no Anvil.
    assert!(add_track_preset(&st, "Bass Rig").is_ok());
}

#[test]
fn an_unknown_preset_name_is_refused_with_the_names_there_are() {
    let (st, _dir) = studio("track-preset-unknown", "");
    let e = add_track_preset(&st, "Banjo Rig").unwrap_err();
    assert!(e.contains("Guitar Rig, Bass Rig"), "{e}");
    assert_eq!(lock(&st).session.tracks.len(), 1);
}

#[test]
fn the_listing_names_what_each_preset_lacks() {
    let (st, _dir) = studio("track-preset-list", "Tolex");
    let listed = track_presets(&st);
    let json = serde_json::to_value(&listed).unwrap();
    assert_eq!(json[0]["name"], "Guitar Rig");
    assert_eq!(json[0]["kind"], "midi");
    assert_eq!(json[0]["chain"][2]["preset"], "PLEXI SHRED");
    assert_eq!(json[0]["missing"], serde_json::json!(["Tolex"]));
    assert_eq!(json[1]["missing"], serde_json::json!(["Tolex"]));
}

#[test]
fn a_preset_is_found_by_name_in_the_plugins_list() {
    let list: Vec<String> = ["INIT", "PLEXI SHRED", "Tweed Bloom"]
        .map(String::from)
        .into();
    assert_eq!(preset_index(&list, "PLEXI SHRED"), Some(1));
    assert_eq!(preset_index(&list, "TWEED BLOOM"), Some(2));
    assert_eq!(preset_index(&list, "CLASSIC"), None);
}

#[test]
fn a_preset_waits_for_its_plugin_and_goes_with_its_insert() {
    // The test thread owns the plugin host, but no plugin opens here.
    let (st, _dir) = studio("track-preset-queue", "");
    let track = add_track_preset(&st, "Bass Rig").unwrap();
    lock(&st).apply_named_presets();
    assert_eq!(lock(&st).named_presets.len(), 2, "waiting for the plugins");
    let tolex = lock(&st)
        .session
        .tracks
        .iter()
        .find(|t| t.id == track)
        .unwrap()
        .inserts[1]
        .uid;
    remove_insert(&st, tolex);
    lock(&st).apply_named_presets();
    let s = lock(&st);
    let left: Vec<_> = s.named_presets.iter().map(|n| n.plugin).collect();
    assert_eq!(left, ["Alnico"]);
}
