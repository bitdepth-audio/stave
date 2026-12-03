//! Reload in place with a real plugin: the installed Bitdepth Contour
//! (skipped where it is not installed). Its reported latency shows, and a
//! reload from a new copy keeps the insert's uid, slot and settings while
//! the engine keeps running.

use super::effects_test::open_studio;
use super::*;
use crate::projects;

#[test]
fn a_reloaded_plugin_keeps_its_slot_and_settings_and_reports_its_latency() {
    let dir = projects::scratch("develop-reload");
    let st = open_studio(&dir);
    let Some(contour) = installed(&st)
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case("Contour") && p.format == "VST3")
    else {
        eprintln!("Bitdepth Contour is not installed: skipped");
        return;
    };
    let track = new_track(&st, Kind::Audio);
    let before = add_insert(&st, track, &contour.id).unwrap();
    let uid = add_insert(&st, track, &contour.id).unwrap();
    let latency = snapshot(&st).latency.get(&uid).copied();
    assert!(
        latency.is_some_and(|l| l > 0),
        "Contour reports its latency: {latency:?}"
    );

    // A setting away from its default, applied by a block of audio.
    let params = insert_parameters(&st, track, uid).unwrap();
    let p = params
        .iter()
        .find(|p| !p.read_only && p.steps == 0)
        .expect("a continuous parameter");
    let value = if p.value > 0.5 { 0.2 } else { 0.8 };
    set_insert_parameter(&st, track, uid, p.index, value).unwrap();
    render(&st);
    let labels = snapshot(&st).plugins.get(&uid).cloned().unwrap();

    let n = lock(&st).reload_plugin(uid, None).unwrap();
    assert_eq!(n, 2, "every insert of the plugin reloads");
    let s = snapshot(&st);
    let inserts: Vec<u32> = s
        .tracks
        .iter()
        .find(|t| t.id == track)
        .unwrap()
        .inserts
        .iter()
        .map(|i| i.uid)
        .collect();
    assert_eq!(inserts, vec![before, uid], "same uids, same slots");
    assert!(
        !Arc::ptr_eq(&labels, s.plugins.get(&uid).unwrap()),
        "a new instance (the dock reopens its editor)"
    );
    let build = lock(&st)
        .builds
        .get(&contour.id)
        .cloned()
        .expect("loaded from a copy");
    assert!(
        build
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("BitdepthContour~"),
        "{}",
        build.display()
    );
    assert_eq!(
        s.latency.get(&uid).copied(),
        latency,
        "the new instance reports the same latency"
    );
    let after = insert_parameters(&st, track, uid).unwrap();
    let kept = after.iter().find(|q| q.index == p.index).unwrap().value;
    assert!(
        (kept - value).abs() < 1e-3,
        "{} kept {value}, reads {kept}",
        p.name
    );
    render(&st);
    let _ = std::fs::remove_dir_all(dir);
}

/// A few blocks of the engine (no device).
fn render(st: &Shared) {
    let mut s = lock(st);
    let rig = s.rig.as_mut().unwrap();
    let mut engine = rig.lend().unwrap();
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    for _ in 0..16 {
        engine.process(&[], &mut [&mut left, &mut right], 128);
    }
    rig.restore(engine);
}
