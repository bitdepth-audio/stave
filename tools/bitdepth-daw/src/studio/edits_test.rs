//! What each mixer and track-parameter edit does besides changing the
//! session, by the way in: the window's controls, a controller knob, and
//! the functions the API calls (its routes are pinned in `api.rs`). Each
//! trace reads `undo steps|times marked unsaved|what the engine was told`.

use super::*;
use crate::automation::{volume_norm, Bp, Param};
use crate::channel_strip::{ChannelTarget, Settings};
use crate::session::Knob;

/// Gtr (1, audio), Keys (2, audio) and Verb (3, a return), with no device.
fn mix() -> Shared {
    test_shared(vec![
        Track::new(1, Kind::Audio, "Gtr".into()),
        Track::new(2, Kind::Audio, "Keys".into()),
        Track::new(3, Kind::Return, "Verb".into()),
    ])
}

fn point(value: f32) -> Vec<Bp> {
    vec![Bp {
        beat: 0.0,
        value,
        curve: 0.0,
    }]
}

fn cc(cc: u8, value: f32) -> MidiIn {
    MidiIn {
        msg: Msg::Expr {
            kind: crate::session::ExprKind::Cc(cc),
            value,
        },
        source: 1,
        time: 0,
    }
}

#[test]
fn the_windows_fader_is_one_step_a_drag_and_overrides_the_automation() {
    let st = mix();
    set_envelope(&st, 1, Param::Volume, point(0.5), None).unwrap();
    assert_eq!(test_trace(&st), "Edit automation|1|lanes");
    set_param(&st, 1, Param::Volume, volume_norm(-6.0)).unwrap();
    assert_eq!(test_trace(&st), "Change parameter|1|lanes,faders");
    set_param(&st, 1, Param::Volume, volume_norm(-12.0)).unwrap();
    assert_eq!(test_trace(&st), "~|1|lanes,faders", "the same drag");
    set_param(&st, 1, Param::Pan, 0.25).unwrap();
    assert_eq!(test_trace(&st), "Change parameter|1|lanes,faders");
    set_param(&st, 1, Param::Pan, 0.25).unwrap();
    assert_eq!(test_trace(&st), "|0|", "where it is already: no step");
    set_param(&st, 1, Param::Send(3), 0.5).unwrap();
    assert_eq!(test_trace(&st), "Change parameter|1|lanes,faders");
    let s = snapshot(&st);
    assert!((s.tracks[0].volume_db + 12.0).abs() < 1e-4);
    assert_eq!(s.tracks[0].pan, -0.5);
    assert!(s.tracks[0].sends.contains_key(&3));
    assert!(s.overridden, "the envelope stops playing");
    assert_eq!(undo(&st), Some("Change parameter"));
    assert_eq!(test_trace(&st), "|1|graph,faders,lanes");
    assert_eq!(undo(&st), Some("Change parameter"));
    assert_eq!(undo(&st), Some("Change parameter"));
    let s = snapshot(&st);
    assert_eq!(s.tracks[0].volume_db, 0.0);
    assert!(!s.overridden, "and plays again once the drag is undone");
    assert_eq!(s.can_undo, Some("Edit automation"));
    test_trace(&st);
    assert!(set_param(&st, 9, Param::Volume, 0.5).is_err());
    assert_eq!(test_trace(&st), "|0|", "no such track");
    // A send at the bottom is off, as a track edit leaves it.
    set_param(&st, 1, Param::Send(3), 0.5).unwrap();
    set_param(&st, 1, Param::Send(3), 0.0).unwrap();
    assert!(snapshot(&st).tracks[0].sends.is_empty());
}

#[test]
fn the_windows_fader_writes_automation_while_armed_and_playing() {
    let st = mix();
    {
        let mut s = lock(&st);
        s.auto_arm = true;
        s.activity = Activity::Playing;
    }
    set_param(&st, 1, Param::Volume, 0.5).unwrap();
    assert_eq!(test_trace(&st), "Record automation|0|lanes,faders");
    set_param(&st, 1, Param::Volume, 0.75).unwrap();
    assert_eq!(test_trace(&st), "|0|lanes,faders", "the same touch");
    let s = snapshot(&st);
    assert_eq!(s.tracks[0].automation[0].points, point(0.75));
    assert!(!s.overridden);
    end_frame(&st);
    assert_eq!(test_trace(&st), "|0|", "still held a frame ago");
    end_frame(&st);
    assert_eq!(test_trace(&st), "|1|lanes", "released: saved");
    assert_eq!(undo(&st), Some("Record automation"));
    assert!(snapshot(&st).tracks[0].automation.is_empty());
}

#[test]
fn a_controller_fader_is_no_step_and_leaves_the_automation_playing() {
    let st = mix();
    set_envelope(&st, 1, Param::Volume, point(0.5), None).unwrap();
    set_knob_ranged(
        &st,
        7,
        Some(Knob {
            cc: 7,
            uid: 1,
            index: 0,
            fader: true,
            lo: 0,
            hi: 1000,
        }),
    )
    .unwrap();
    assert_eq!(test_trace(&st), "Edit automation|2|lanes");
    midi_in(&st, &[cc(7, volume_norm(-6.0))]);
    assert_eq!(test_trace(&st), "|1|track faders");
    let s = snapshot(&st);
    assert!((s.tracks[0].volume_db + 6.0).abs() < 1e-4);
    assert!(!s.overridden);
    assert_eq!(s.can_undo, Some("Edit automation"));
}

#[test]
fn a_track_edit_is_a_step_when_it_changes_the_track_and_rebuilds_for_arm_monitor_input_and_pre() {
    let st = mix();
    type Change = fn(&mut Track);
    let edits: [(&str, Change, &str); 11] = [
        ("volume", |t| t.volume_db = -6.0, "Edit track|1|faders"),
        ("the same volume", |t| t.volume_db = -6.0, "|0|"),
        ("nothing", |_| {}, "|0|"),
        ("solo", |t| t.solo = true, "Edit track|1|faders"),
        ("colour", |t| t.color = Some(2), "Edit track|1|faders"),
        (
            "output",
            |t| t.output = Some("Out 3-4".into()),
            "Edit track|1|faders",
        ),
        ("print", |t| t.print = true, "Edit track|1|faders"),
        ("arm", |t| t.arm = true, "Edit track|1|graph,faders"),
        (
            "monitor",
            |t| t.monitor = crate::session::Monitor::In,
            "Edit track|1|graph,faders",
        ),
        ("pre", |t| t.pre = true, "Edit track|1|graph,faders"),
        (
            "input",
            |t| t.input = Some("In 1".into()),
            "Edit track|1|graph,faders",
        ),
    ];
    for (what, edit, trace) in edits {
        edit_track(&st, 1, edit).unwrap();
        assert_eq!(test_trace(&st), trace, "{what}");
    }
    edit_track(&st, 1, |t| {
        t.volume_db = 40.0;
        t.pan = -3.0;
        t.sends.insert(3, 9.0);
        t.sends.insert(2, -70.0);
    })
    .unwrap();
    let s = snapshot(&st);
    let t = &s.tracks[0];
    assert_eq!((t.volume_db, t.pan), (6.0, -1.0), "clamped");
    assert_eq!(t.sends.get(&3), Some(&6.0));
    assert!(!t.sends.contains_key(&2), "a send at the bottom is off");
    test_trace(&st);
    assert_eq!(
        edit_track(&st, 9, |t| t.mute = true),
        Err("no such track".into())
    );
    assert_eq!(test_trace(&st), "|0|", "no such track");
    type Toggle = fn(&Shared, u32) -> Result<(), String>;
    let toggles: [(Toggle, &str); 2] = [
        (toggle_mute, "Edit track|1|faders"),
        (toggle_arm, "Edit track|1|graph,faders"),
    ];
    for (toggle, trace) in toggles {
        toggle(&st, 2).unwrap();
        assert_eq!(test_trace(&st), trace);
    }
    rename(&st, 2, "Rhodes").unwrap();
    set_print(&st, 2, true).unwrap();
    set_insert(&st, 2, None).unwrap();
    assert_eq!(
        test_trace(&st),
        "Edit track+Edit track|2|faders,faders",
        "it had no insert to take out"
    );
    assert!(toggle_mute(&st, 9).is_err() && rename(&st, 9, "x").is_err());
    assert!(set_print(&st, 9, true).is_err() && set_insert(&st, 9, None).is_err());
    assert_eq!(test_trace(&st), "|0|");
}

#[test]
fn a_tracks_input_is_a_step_only_when_it_changes() {
    let st = mix();
    set_hardware_input(&st, 1, Some("In 1".into())).unwrap();
    assert_eq!(test_trace(&st), "Set hardware input|1|graph,faders");
    set_hardware_input(&st, 1, Some("In 1".into())).unwrap();
    set_plugin_input(&st, 1, None).unwrap();
    assert_eq!(test_trace(&st), "|0|");
    assert!(set_hardware_input(&st, 3, None).is_err(), "a return");
    assert_eq!(test_trace(&st), "|0|");
}

#[test]
fn main_volume_and_balance_are_one_step_a_drag_and_the_limiter_a_step_a_change() {
    let st = mix();
    set_main_volume(&st, -3.0);
    set_main_volume(&st, -90.0);
    assert_eq!(test_trace(&st), "Main volume+~|2|faders,faders");
    assert_eq!(snapshot(&st).main_db, -70.0);
    set_master_pan(&st, 0.5);
    set_master_pan(&st, 4.0);
    set_master_pan(&st, 1.0);
    assert_eq!(test_trace(&st), "Main balance+~|2|faders,faders");
    assert_eq!(snapshot(&st).main_strip.pan, 1.0);
    let on = snapshot(&st).main_strip.limiter;
    set_main_limiter(&st, Some(!on), Some(-40.0));
    assert_eq!(test_trace(&st), "Main limiter|1|graph");
    assert_eq!(snapshot(&st).main_strip.ceiling_db, -12.0);
    set_main_limiter(&st, Some(!on), None);
    set_main_limiter(&st, None, None);
    assert_eq!(test_trace(&st), "|0|", "unchanged");
}

/// With only a MIDI track armed, Record began the MIDI take before it
/// found there was no device, and the next Stop recorded it.
#[test]
fn record_without_a_device_begins_no_take() {
    let mut keys = Track::new(1, Kind::Midi, "Keys".into());
    keys.arm = true;
    let st = test_shared(vec![keys]);
    assert!(start_record(&st).unwrap_err().contains("no audio device"));
    stop(&st);
    assert_eq!(test_trace(&st), "|0|");
    assert_eq!(snapshot(&st).can_undo, None);
}

#[test]
fn a_channel_strip_is_one_step_a_drag_and_rebuilds_without_a_live_strip() {
    let st = mix();
    let comp = |ratio| Settings {
        comp: true,
        ratio,
        ..Settings::default()
    };
    set_strip(&st, ChannelTarget::Track(1), comp(4.0));
    set_strip(&st, ChannelTarget::Track(1), comp(5.0));
    assert_eq!(test_trace(&st), "Channel strip+~|2|graph,graph");
    set_strip(&st, ChannelTarget::Track(2), comp(4.0));
    set_strip(&st, ChannelTarget::Main, comp(4.0));
    assert_eq!(test_trace(&st), "Channel strip+Channel strip|2|graph,graph");
    assert_eq!(snapshot(&st).tracks[0].strip.ratio, 5.0);
    assert_eq!(snapshot(&st).main_strip.strip.ratio, 4.0);
    set_strip(&st, ChannelTarget::Track(9), comp(4.0));
    assert_eq!(test_trace(&st), "|0|", "no such track");
}

#[test]
fn an_envelope_edit_is_a_step_when_it_changes_the_envelope() {
    let st = mix();
    let drag = Some(gesture("drag"));
    set_envelope(&st, 1, Param::Pan, point(0.2), drag).unwrap();
    set_envelope(&st, 1, Param::Pan, point(0.3), drag).unwrap();
    assert_eq!(test_trace(&st), "Edit automation+~|2|lanes,lanes");
    set_envelope(&st, 1, Param::Pan, point(0.3), None).unwrap();
    set_envelope(&st, 1, Param::Volume, Vec::new(), None).unwrap();
    assert_eq!(test_trace(&st), "|0|", "the envelopes are as they were");
    assert_eq!(
        set_envelope(&st, 9, Param::Pan, point(0.3), None),
        Err("no such track".into())
    );
    assert_eq!(test_trace(&st), "|0|", "no such track");
    set_envelope(&st, 1, Param::Pan, Vec::new(), None).unwrap();
    assert!(snapshot(&st).tracks[0].automation.is_empty());
    assert_eq!(test_trace(&st), "Edit automation|1|lanes");
    reenable_all(&st);
    assert_eq!(test_trace(&st), "Re-enable automation|1|lanes");
}

#[test]
fn lanes_and_knob_maps_are_unsaved_work_but_no_step() {
    let st = mix();
    toggle_lanes(&st, 1);
    add_lane(&st, 1);
    set_lane(&st, 1, 0, Param::Pan);
    remove_lane(&st, 1, 0);
    toggle_lanes(&st, 9);
    set_knob(&st, 20, None).unwrap();
    assert_eq!(test_trace(&st), "|6|");
    assert!(snapshot(&st).can_undo.is_none());
}

#[test]
fn adding_duplicating_and_deleting_a_track_are_a_step_each() {
    let st = mix();
    lock(&st).session.next = 4;
    let new = new_track(&st, Kind::Audio);
    assert_eq!(test_trace(&st), "Add track|1|graph");
    let copy = duplicate_track(&st, new).unwrap();
    assert_eq!(test_trace(&st), "Duplicate track|1|graph,faders");
    delete(&st, copy);
    delete(&st, 99);
    assert_eq!(test_trace(&st), "Delete track|1|graph,faders");
    assert!(duplicate_track(&st, 99).is_err());
    assert_eq!(test_trace(&st), "|0|");
    assert_eq!(snapshot(&st).tracks.len(), 4);
}
