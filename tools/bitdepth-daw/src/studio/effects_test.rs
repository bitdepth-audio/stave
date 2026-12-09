//! Exercise the mixer controls with installed VST3s through the DAW's real playback graph.
//! This test never opens the system's audio stream.

use super::*;
use crate::projects;
use stave_host::wav;
use std::path::Path;

pub(crate) fn open_studio(dir: &Path) -> Shared {
    let mut studio = Studio::empty(dir.to_path_buf());
    studio.adopt(projects::read(dir).unwrap());
    studio.attach(Rig::without_stream().unwrap());
    Arc::new(Mutex::new(studio))
}

/// Drive half a second of playback, measuring the final quarter after parameter smoothing.
fn output_rms(st: &Shared) -> f64 {
    let mut s = lock(st);
    let rig = s.rig.as_mut().unwrap();
    let mut engine = rig.lend().unwrap();
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    let mut sum = 0.0;
    for block in 0..192 {
        engine.process(&[], &mut [&mut left, &mut right], 128);
        if block >= 96 {
            sum += left.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
        }
    }
    rig.restore(engine);
    (sum / (96.0 * 128.0)).sqrt()
}

fn assert_near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 0.002,
        "actual {actual}, expected {expected}"
    );
}

fn named(parameter: &InsertParameter, name: &str) -> bool {
    parameter
        .name
        .rsplit('·')
        .next()
        .unwrap()
        .trim()
        .eq_ignore_ascii_case(name)
}

#[test]
#[ignore = "requires the installed Bitdepth Heirloom, Shiver and Ribbon VST3s"]
fn effects_edit_live_audio_switch_tracks_and_restore_scenes_after_reopen() {
    let dir = projects::scratch("effects-editor");
    let source = dir.join("tone.wav");
    let tone: Vec<f32> = (0..480_000)
        .map(|i| 0.1 * (i as f32 * std::f32::consts::TAU / 128.0).sin())
        .collect();
    wav::write(
        &source,
        &wav::Audio {
            sample_rate: 48_000,
            channels: vec![tone],
        },
    )
    .unwrap();
    let st = open_studio(&dir);
    let guitar = new_track(&st, Kind::Audio);
    let fx_return = new_track(&st, Kind::Return);
    rename(&st, guitar, "Guitar").unwrap();
    import(&st, &source, Some(guitar), 0.0).unwrap();
    select(&st, guitar);
    let catalog = installed(&st);
    let mut chain = Vec::new();
    for name in ["Heirloom", "Shiver", "Ribbon"] {
        let plugin = catalog
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name) && p.format == "VST3")
            .unwrap_or_else(|| panic!("missing {name} VST3"));
        let uid = add_insert(&st, guitar, &plugin.id).unwrap();
        chain.push(uid);
        let params = insert_parameters(&st, guitar, uid).unwrap();
        assert!(params.iter().any(|p| !p.read_only));
        eprintln!(
            "{name}: {} live parameters ({})",
            params.len(),
            params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if name != "Heirloom" {
            toggle_bypass(&st, uid);
        }
    }
    // A timer capture of unchanged native plugins must preserve the loaded
    // arrangement identity. A native parameter edit discovered on the next
    // capture still publishes the new blob while the old view stays intact.
    lock(&st).capture_plugins();
    let before_capture = snapshot(&st);
    lock(&st).capture_plugins();
    let unchanged_capture = snapshot(&st);
    assert!(before_capture
        .tracks
        .same_version(&unchanged_capture.tracks));
    assert!(Arc::ptr_eq(
        &before_capture.plugins,
        &unchanged_capture.plugins
    ));
    let heirloom = chain[0];
    let params = insert_parameters(&st, guitar, heirloom).unwrap();
    let index = |name: &str| params.iter().find(|p| named(p, name)).unwrap().index;
    let mix = index("mix");
    let output = index("output");
    set_insert_parameter(&st, guitar, heirloom, mix, 0.0).unwrap();
    start_play(&st).unwrap();
    let dry = output_rms(&st);
    assert_near(dry, 0.1 / 2.0_f64.sqrt());
    store_scene(&st, guitar, 0).unwrap();

    // A scene must supersede an earlier move even when that move is still waiting for audio.
    set_insert_parameter(&st, guitar, heirloom, output, 0.125).unwrap();
    recall_scene(&st, guitar, 0).unwrap();
    assert_near(output_rms(&st), dry);
    set_insert_parameter(&st, guitar, heirloom, output, 0.25).unwrap();
    let quiet = output_rms(&st);
    assert_near(quiet / dry, 10_f64.powf(-12.0 / 20.0));
    store_scene(&st, guitar, 1).unwrap();
    toggle_bypass(&st, heirloom);
    let bypassed = output_rms(&st);
    assert_near(bypassed, dry);
    store_scene(&st, guitar, 2).unwrap();
    recall_scene(&st, guitar, 1).unwrap();
    assert_near(output_rms(&st), quiet);

    select(&st, fx_return);
    assert_eq!(snapshot(&st).selected, Some(fx_return));
    assert!(set_insert_parameter(&st, fx_return, heirloom, output, 1.0).is_err());
    let ribbon = catalog
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case("Ribbon") && p.format == "VST3")
        .unwrap();
    let return_insert = add_insert(&st, fx_return, &ribbon.id).unwrap();
    let return_mix = insert_parameters(&st, fx_return, return_insert)
        .unwrap()
        .into_iter()
        .find(|p| named(p, "mix"))
        .unwrap()
        .index;
    set_insert_parameter(&st, fx_return, return_insert, return_mix, 0.9).unwrap();
    store_scene(&st, fx_return, 0).unwrap();
    assert_near(output_rms(&st), quiet);
    select(&st, guitar);
    assert_eq!(snapshot(&st).selected, Some(guitar));
    // Save an edit before the next device callback: a plugin blob alone can lag that edit.
    set_insert_parameter(&st, guitar, heirloom, output, 0.375).unwrap();
    request(&st, Op::Save).unwrap();
    drop(st);

    let reopened = open_studio(&dir);
    let snapshot = snapshot(&reopened);
    let track = snapshot.tracks.iter().find(|t| t.id == guitar).unwrap();
    assert_eq!(
        track.inserts.iter().map(|i| i.uid).collect::<Vec<_>>(),
        chain
    );
    assert_eq!(
        track.inserts.iter().map(|i| i.bypass).collect::<Vec<_>>(),
        [false, true, true]
    );
    assert!(track.fx_scenes.iter().all(Option::is_some));
    let send_fx = snapshot.tracks.iter().find(|t| t.id == fx_return).unwrap();
    assert_eq!(send_fx.inserts.len(), 1);
    assert!(send_fx.fx_scenes[0].is_some() && send_fx.fx_scenes[1].is_none());
    let restored_mix = insert_parameters(&reopened, fx_return, return_insert)
        .unwrap()
        .into_iter()
        .find(|p| p.index == return_mix)
        .unwrap();
    assert_near(restored_mix.value, 0.9);
    start_play(&reopened).unwrap();
    let persisted = output_rms(&reopened);
    assert_near(persisted / dry, 10_f64.powf(-6.0 / 20.0));
    for (slot, expected) in [(0, dry), (1, quiet), (2, bypassed)] {
        recall_scene(&reopened, guitar, slot).unwrap();
        assert_near(output_rms(&reopened), expected);
    }
    eprintln!("DAW output RMS: dry {dry:.6}, -12 dB {quiet:.6}, bypassed {bypassed:.6}, reopened -6 dB {persisted:.6}");
    lock(&reopened).capture_plugins();
    let before_native = super::snapshot(&reopened);
    let stable_id = {
        let mut s = lock(&reopened);
        let control = &mut s
            .plugins
            .get()
            .unwrap()
            .loaded
            .get_mut(&return_insert)
            .unwrap()
            .control;
        let id = control.params()[return_mix as usize].id.0;
        assert!(control.set_value(return_mix, 0.45));
        id
    };
    // Editing the native controller bypassed Studio's normal setters. A
    // capture must materialize that change only on the affected track.
    assert!(super::snapshot(&reopened)
        .tracks
        .same_version(&before_native.tracks));
    assert!(lock(&reopened).capture_plugins());
    let after_native = super::snapshot(&reopened);
    let before = before_native
        .tracks
        .iter()
        .find(|t| t.id == fx_return)
        .unwrap();
    let after = after_native
        .tracks
        .iter()
        .find(|t| t.id == fx_return)
        .unwrap();
    assert_near(before.inserts[0].values[&stable_id], 0.9);
    assert_near(after.inserts[0].values[&stable_id], 0.45);
    assert!(!before.same_version(after));
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}
