//! Installed-instrument integration test. BITDEPTH_SD3_STATE points to the
//! VST3's own saved Fields of Rock / six-output component state.
use super::*;
use crate::export::{Format, Options, Range};
use crate::projects;
use crate::session::{Insert, Note, Session};
use stave_host::wav::{self, Audio};
use std::path::Path;

const NAMES: [&str; 6] = ["Kick", "Snare", "Hats", "Overheads", "Room", "Toms"];
const SOURCE: u32 = 114;
const UID: u32 = 116;

fn pump(st: &Shared, blocks: usize) {
    let mut engine = lock(st).rig.as_mut().unwrap().lend().unwrap();
    // The processor runs on an audio worker while Cocoa services SD3's
    // asynchronous library loader on the main thread, as in the running app.
    let audio = std::thread::spawn(move || {
        let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
        for _ in 0..blocks {
            engine.process(&[], &mut [&mut left, &mut right], 128);
        }
        engine
    });
    while !audio.is_finished() {
        crate::run_loop::service(Duration::from_millis(10));
    }
    lock(st)
        .rig
        .as_mut()
        .unwrap()
        .restore(audio.join().unwrap());
}

fn export_mix(st: &Shared, dir: &Path) -> (Audio, Vec<Audio>) {
    poll(st);
    let options = Options {
        range: Range::Beats(0.0, 12.0),
        master: false,
        stems: true,
        format: Format::Float32,
        folder: Some(dir.join("Exports")),
        ..Options::default()
    };
    let result = export(st, options).unwrap().wait().unwrap();
    assert_eq!(
        result.files.len(),
        9,
        "Main, seven track stems and their sidecar"
    );
    let read = |i: usize| wav::read(&result.files[i]).unwrap();
    let owner = read(1);
    assert!(
        owner.channels.iter().flatten().all(|x| *x == 0.0),
        "the instrument must not double-feed Main"
    );
    let stems = (2..8).map(read).collect();
    (read(0), stems)
}

fn peak(stem: &Audio, start: usize, end: usize) -> f32 {
    stem.channels
        .iter()
        .flat_map(|ch| &ch[start..end])
        .map(|x| x.abs())
        .fold(0.0, f32::max)
}

fn sum_error(main: &Audio, stems: &[Audio]) -> f32 {
    (0..2)
        .flat_map(|c| {
            (0..main.channels[c].len()).map(move |n| {
                let sum: f32 = stems.iter().map(|s| s.channels[c][n]).sum();
                (main.channels[c][n] - sum).abs()
            })
        })
        .fold(0.0, f32::max)
}

pub(crate) fn sd3_six_stereo_outputs_play_mix_freeze_export_and_reopen() {
    let dir = projects::scratch("sd3-six-outs");
    let state =
        std::fs::read(std::env::var_os("BITDEPTH_SD3_STATE").expect("set BITDEPTH_SD3_STATE"))
            .unwrap();
    let mut t = Track::new(SOURCE, Kind::Midi, "Drum notes".into());
    t.inserts.push(Insert {
        uid: UID,
        plugin: "/Library/Audio/Plug-Ins/VST3/Superior Drummer 3.vst3".into(),
        name: "Superior Drummer 3".into(),
        vendor: "Toontrack".into(),
        stereo_outputs: 1,
        bypass: false,
        state: state.into(),
        values: Default::default(),
        automation: Default::default(),
        mpe_bend: crate::session::MPE_BEND,
    });
    projects::write(
        &dir,
        &Session {
            next: UID + 1,
            tracks: vec![t],
            ..Default::default()
        },
    )
    .unwrap();
    let st = effects_test::open_studio(&dir);
    let notes: Vec<_> = [36, 38, 42, 49, 45, 51]
        .into_iter()
        .enumerate()
        .map(|(i, key)| Note {
            beat: i as f64 * 2.0 + 0.25,
            len: 0.125,
            key,
            velocity: 0.9,
        })
        .collect();
    let clip = add_midi_clip(&st, SOURCE, 0.0, 12.0, notes.clone()).unwrap();
    pump(&st, 2);
    let native = editor_owner(&st, UID).expect("SD3 native VST3 controller");
    let receivers = setup_drum_outputs(&st, SOURCE, UID).unwrap();
    assert_eq!(receivers.len(), 6);
    assert_eq!(setup_drum_outputs(&st, SOURCE, UID).unwrap(), receivers);
    let check = |st: &Shared| {
        let snap = snapshot(st);
        let source = snap.tracks.iter().find(|t| t.id == SOURCE).unwrap();
        assert_eq!(source.clips[0].id, clip);
        assert_eq!(&source.clips[0].notes[..], notes);
        assert_eq!(source.inserts[0].uid, UID);
        assert_eq!(source.inserts[0].stereo_outputs, 6);
        assert_eq!(
            snap.tracks.iter().map(|t| t.inserts.len()).sum::<usize>(),
            1
        );
        for (i, &id) in receivers.iter().enumerate() {
            let track = snap.tracks.iter().find(|t| t.id == id).unwrap();
            let route = track.plugin_input.as_ref().unwrap();
            assert_eq!(
                (route.track, route.insert, route.bus),
                (SOURCE, UID, i as u8)
            );
            assert_eq!(track.name, NAMES[i]);
        }
    };
    check(&st);
    assert_eq!(editor_owner(&st, UID), Some(native));
    assert_eq!(undo(&st), Some("Set up instrument outputs"));
    {
        let before = snapshot(&st);
        assert_eq!(before.tracks.len(), 1);
        assert_eq!(before.tracks[0].inserts[0].stereo_outputs, 1);
        assert_eq!(&before.tracks[0].clips[0].notes[..], notes);
        assert_eq!(editor_owner(&st, UID), Some(native));
    }
    assert_eq!(redo(&st), Some("Set up instrument outputs"));
    check(&st);
    assert_eq!(editor_owner(&st, UID), Some(native));
    restore_stereo_output(&st, SOURCE, UID).unwrap();
    let parked = snapshot(&st);
    assert_eq!(parked.tracks.len(), 7);
    for track in parked.tracks.iter().filter(|t| t.kind == Kind::Audio) {
        assert!(track.plugin_input.is_none() && track.parked_plugin_input.is_some());
        assert_eq!(track.monitor, crate::session::Monitor::Off);
        assert!(!track.arm);
    }
    assert_eq!(editor_owner(&st, UID), Some(native));
    assert_eq!(undo(&st), Some("Restore stereo instrument"));
    check(&st);
    assert_eq!(redo(&st), Some("Restore stereo instrument"));
    assert_eq!(setup_drum_outputs(&st, SOURCE, UID).unwrap(), receivers);
    check(&st);
    assert_eq!(editor_owner(&st, UID), Some(native));
    // Library loading is asynchronous. Drive real callback blocks until all six buses meter.
    let mut heard = [false; 6];
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while heard.contains(&false) && std::time::Instant::now() < deadline {
        start_play(&st).unwrap();
        pump(&st, 2250);
        let m = meters(&st);
        for (i, tid) in receivers.iter().enumerate() {
            heard[i] |= m.tracks.iter().any(|(id, p)| id == tid && *p > 1.0e-5);
        }
        stop(&st);
        poll(&st);
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(
        heard.iter().all(|v| *v),
        "receivers heard = {heard:?}; error = {:?}",
        snapshot(&st).error
    );
    let (mix, stems) = export_mix(&st, &dir);
    assert!(
        sum_error(&mix, &stems) < 1.0e-6,
        "Main includes exactly the six receiver signals"
    );
    let peaks: Vec<_> = stems
        .iter()
        .map(|s| peak(s, 0, s.channels[0].len()))
        .collect();
    assert!(
        peaks.iter().all(|p| *p > 0.0001),
        "all six exports carry audio: {peaks:?}"
    );
    eprintln!(
        "Six stem peaks {peaks:?}, maximum residual after summing: {}",
        sum_error(&mix, &stems)
    );
    // Close-mic tracks receive their isolated hits. Room and overhead mics legitimately contain bleed.
    let hit_peak =
        |bus: usize, i: usize| peak(&stems[bus], 6000 + 48000 * i, 6000 + 48000 * i + 12000);
    let matrix: Vec<Vec<_>> = (0..6)
        .map(|bus| (0..6).map(|i| hit_peak(bus, i)).collect())
        .collect();
    eprintln!("Peaks by bus, across isolated kick/snare/hat/crash/tom/ride hits: {matrix:?}");
    for (bus, hit) in [(0, 0), (1, 1), (2, 2), (5, 4)] {
        assert!(
            hit_peak(bus, hit) > 0.0005,
            "{} must respond to its MIDI note",
            NAMES[bus]
        );
        assert!(
            hit_peak(bus, hit) > hit_peak(bus, (hit + 1) % 6) * 2.0,
            "{} should distinguish isolated hits from spill",
            NAMES[bus]
        );
    }
    // Dry and printed virtual inputs must make independent stereo takes, even
    // with no hardware input device. Restore the working session afterwards.
    edit_track(&st, receivers[0], |t| t.arm = true).unwrap();
    edit_track(&st, receivers[1], |t| {
        t.arm = true;
        t.print = true;
    })
    .unwrap();
    start_record(&st).unwrap();
    pump(&st, 900);
    stop(&st);
    let takes = snapshot(&st);
    for (bus, id) in receivers[..2].iter().enumerate() {
        let clip = &takes.tracks.iter().find(|t| t.id == *id).unwrap().clips[0];
        let audio = wav::read(&dir.join(&clip.file)).unwrap();
        assert_eq!(audio.channels.len(), 2);
        let kick = peak(&audio, 6000, 18000);
        let snare = peak(&audio, 54000, 66000);
        assert!(if bus == 0 {
            kick > 2.0 * snare
        } else {
            snare > 2.0 * kick
        });
        eprintln!(
            "Recorded {} stereo take, kick/snare window peaks {kick:.5}/{snare:.5}",
            NAMES[bus]
        );
    }
    assert_eq!(undo(&st), Some("Record"));
    edit_track(&st, receivers[0], |t| t.arm = false).unwrap();
    edit_track(&st, receivers[1], |t| {
        t.arm = false;
        t.print = false;
    })
    .unwrap();
    for (i, &id) in receivers.iter().enumerate() {
        edit_track(&st, id, |t| t.solo = true).unwrap();
        let (main, solo) = export_mix(&st, &dir);
        assert!(peak(&solo[i], 12000, 288000) > 0.0001);
        assert!(sum_error(&main, &solo) < 2.0e-5);
        for (j, stem) in solo.iter().enumerate().filter(|(j, _)| *j != i) {
            assert!(
                peak(stem, 12000, 288000) < 1.0e-6,
                "{} leaks through {} solo",
                NAMES[j],
                NAMES[i]
            );
        }
        edit_track(&st, id, |t| {
            t.solo = false;
            t.mute = true
        })
        .unwrap();
        let (_, muted) = export_mix(&st, &dir);
        assert!(peak(&muted[i], 12000, 288000) < 1.0e-6);
        assert!(peak(&muted[(i + 1) % 6], 12000, 288000) > 0.0001);
        edit_track(&st, id, |t| {
            t.mute = false;
            t.volume_db = -70.0;
        })
        .unwrap();
        let (_, fader_down) = export_mix(&st, &dir);
        assert!(peak(&fader_down[i], 12000, 288000) < 1.0e-6);
        assert!(peak(&fader_down[(i + 1) % 6], 12000, 288000) > 0.0001);
        edit_track(&st, id, |t| t.volume_db = 0.0).unwrap();
    }
    assert!(
        freeze(&st, SOURCE, true).is_err(),
        "a stereo freeze would collapse the multichannel source"
    );
    poll(&st);
    freeze(&st, receivers[0], true)
        .unwrap()
        .unwrap()
        .wait()
        .unwrap();
    let (_, frozen) = export_mix(&st, &dir);
    edit_track(&st, receivers[0], |t| t.volume_db = -12.0).unwrap();
    let (_, attenuated) = export_mix(&st, &dir);
    let ratio = peak(&attenuated[0], 12000, 288000) / peak(&frozen[0], 12000, 288000);
    assert!(
        (ratio - gain(-12.0)).abs() < 0.001,
        "frozen kick's independent fader: {ratio}"
    );
    freeze(&st, receivers[0], false).unwrap();
    request(&st, Op::Save).unwrap();
    drop(st);
    let reopened = effects_test::open_studio(&dir);
    check(&reopened);
    let snap = snapshot(&reopened);
    assert_eq!(
        snap.tracks
            .iter()
            .find(|t| t.id == receivers[0])
            .unwrap()
            .volume_db,
        -12.0
    );
    assert!(snap.tracks[0].inserts[0]
        .state
        .windows(18)
        .any(|b| b == b"SL-FIELDSOFROCKSTO"));
    rename(&reopened, receivers[0], "Close kick");
    restore_stereo_output(&reopened, SOURCE, UID).unwrap();
    request(&reopened, Op::Save).unwrap();
    drop(reopened);
    let stereo = effects_test::open_studio(&dir);
    let saved = snapshot(&stereo);
    assert_eq!(saved.tracks[0].inserts[0].stereo_outputs, 1);
    assert!(saved
        .tracks
        .iter()
        .skip(1)
        .all(|t| t.parked_plugin_input.is_some() && t.plugin_input.is_none()));
    assert_eq!(setup_drum_outputs(&stereo, SOURCE, UID).unwrap(), receivers);
    let kick = snapshot(&stereo)
        .tracks
        .into_iter()
        .find(|t| t.id == receivers[0])
        .unwrap();
    assert_eq!(kick.name, "Close kick");
    assert_eq!(kick.volume_db, -12.0);
    restore_stereo_output(&stereo, SOURCE, UID).unwrap();
    set_hardware_input(&stereo, receivers[5], None).unwrap();
    let reconnected = setup_drum_outputs(&stereo, SOURCE, UID).unwrap();
    assert_eq!(reconnected[..5], receivers[..5]);
    assert_ne!(
        reconnected[5], receivers[5],
        "an explicitly reassigned track stays independent"
    );
    assert!(snapshot(&stereo)
        .tracks
        .into_iter()
        .find(|t| t.id == receivers[5])
        .unwrap()
        .plugin_input
        .is_none());
    drop(stereo);
    std::fs::remove_dir_all(dir).unwrap();
}

pub(crate) fn sd3_prepared_project_keeps_midi_and_plays_six_channels() {
    let original =
        PathBuf::from(std::env::var_os("BITDEPTH_SD3_PROJECT").expect("set BITDEPTH_SD3_PROJECT"));
    let dir = projects::scratch("sd3-prepared-project");
    std::fs::copy(original.join("session.json"), dir.join("session.json")).unwrap();
    std::os::unix::fs::symlink(original.join("Samples"), dir.join("Samples")).unwrap();
    let started = std::time::Instant::now();
    let st = effects_test::open_studio(&dir);
    eprintln!(
        "Time to open the prepared project and attach its 48 kHz engine: {:.2}s",
        started.elapsed().as_secs_f64()
    );
    let snap = snapshot(&st);
    let src = snap.tracks.iter().find(|t| t.id == SOURCE).unwrap();
    assert_eq!(src.inserts[0].uid, UID);
    assert_eq!(src.inserts[0].stereo_outputs, 6);
    assert!(src.clips.iter().all(|c| !c.notes.is_empty()));
    let receivers: Vec<_> = NAMES
        .iter()
        .enumerate()
        .map(|(bus, name)| {
            snap.tracks
                .iter()
                .find(|t| {
                    t.name == *name
                        && t.plugin_input.is_some_and(|p| {
                            p.track == SOURCE && p.insert == UID && p.bus as usize == bus
                        })
                })
                .unwrap()
                .id
        })
        .collect();
    let mut peaks = [0f32; 6];
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while peaks.iter().any(|p| *p < 0.0001) && std::time::Instant::now() < deadline {
        start_play(&st).unwrap();
        pump(&st, 7500);
        let levels = meters(&st);
        for (i, id) in receivers.iter().enumerate() {
            if let Some((_, level)) = levels.tracks.iter().find(|(track, _)| track == id) {
                peaks[i] = peaks[i].max(*level);
            }
        }
        stop(&st);
        poll(&st);
        std::thread::sleep(Duration::from_millis(80));
    }
    eprintln!(
        "Prepared session: {} source clips / {} editable MIDI notes / {} insert; peaks {:?}",
        src.clips.len(),
        src.clips.iter().map(|c| c.notes.len()).sum::<usize>(),
        src.inserts.len(),
        peaks
    );
    assert!(
        peaks.iter().all(|p| *p > 0.0001),
        "each receiver should carry the actual song"
    );
    drop(st);
    std::fs::remove_dir_all(dir).unwrap();
}
