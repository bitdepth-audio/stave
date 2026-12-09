//! What each mixer and track-parameter route does besides changing the
//! session (traces as in `studio/edits_test.rs`): the same edits as the
//! window's, by other paths.

use super::*;
use crate::session::Track;

/// Gtr (1, audio, plugin 7, volume automated) and Verb (2, a return).
fn mix() -> Shared {
    let mut gtr = Track::new(1, Kind::Audio, "Gtr".into());
    gtr.inserts.push(
        serde_json::from_value(serde_json::json!({
            "uid": 7, "plugin": "x", "name": "x", "vendor": "", "bypass": false
        }))
        .unwrap(),
    );
    let st = test_shared(vec![gtr, Track::new(2, Kind::Return, "Verb".into())]);
    post(&st, "/api/automation", "track=1&param=volume&points=0:0.5");
    assert_eq!(test_trace(&st), "Edit automation|1|lanes");
    st
}

/// POST `path?q`; the status and the trace.
fn post(st: &Shared, path: &str, q: &str) -> &'static str {
    route_post(st, path, Query(q), &[]).0
}

fn posted(st: &Shared, path: &str, q: &str) -> String {
    assert_eq!(post(st, path, q), "200 OK", "{path}?{q}");
    test_trace(st)
}

#[test]
fn the_mixer_route_is_a_step_a_call_and_leaves_the_automation_playing() {
    let st = mix();
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&volume=-6"),
        "Edit track|1|faders"
    );
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&volume=-12"),
        "Edit track|1|faders"
    );
    let s = snapshot(&st);
    assert_eq!(s.tracks[0].volume_db, -12.0);
    assert!(!s.overridden, "the envelope still plays over the new level");
    for (q, trace) in [
        ("track=1", "Edit track|1|faders"),
        (
            "track=1&pan=0.5&solo=on&send=2:-12&output=Out+3-4",
            "Edit track|1|faders",
        ),
        ("track=1&monitor=in", "Edit track|1|graph,faders"),
        ("track=1&pre=on", "Edit track|1|graph,faders"),
        ("track=1&input=In+1", "Set hardware input|1|graph,faders"),
        ("track=1&input=In+1", "|0|"),
        (
            "track=1&input=In+2&volume=3",
            "Set hardware input+Edit track|2|graph,faders,faders",
        ),
        ("track=9&volume=3", "|0|"),
    ] {
        assert_eq!(posted(&st, "/api/mixer", q), trace, "{q}");
    }
    let s = snapshot(&st);
    let t = &s.tracks[0];
    assert_eq!((t.pan, t.solo, t.pre, t.volume_db), (0.5, true, true, 3.0));
    assert_eq!(t.sends.get(&2), Some(&-12.0));
    assert_eq!(t.output.as_deref(), Some("Out 3-4"));
    assert_eq!(t.input.as_deref(), Some("In 2"));
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&send=2:-70&volume=40&solo=maybe"),
        "Edit track|1|faders"
    );
    let s = snapshot(&st);
    assert!(s.tracks[0].sends.is_empty() && !s.tracks[0].solo);
    assert_eq!(s.tracks[0].volume_db, 6.0);
    for bad in ["volume=-6", "track=1&volume=loud", "track=1&send=2"] {
        assert_eq!(post(&st, "/api/mixer", bad), "409 Conflict", "{bad}");
        assert_eq!(test_trace(&st), "|0|", "{bad}");
    }
}

#[test]
fn the_mixer_route_for_main_is_volume_balance_and_limiter() {
    let st = mix();
    assert_eq!(
        posted(&st, "/api/mixer", "track=main&volume=-3"),
        "Main volume|1|faders"
    );
    assert_eq!(
        posted(&st, "/api/mixer", "track=main&volume=-4"),
        "~|1|faders"
    );
    assert_eq!(
        posted(&st, "/api/mixer", "track=main&pan=0.2"),
        "Main balance|1|faders"
    );
    assert_eq!(
        posted(&st, "/api/mixer", "track=main&pan=0.3"),
        "~|1|faders"
    );
    assert_eq!(posted(&st, "/api/mixer", "track=main&pan=0.3"), "|0|");
    let on = snapshot(&st).main_strip.limiter;
    let flip = if on { "off" } else { "on" };
    assert_eq!(
        posted(
            &st,
            "/api/mixer",
            &format!("track=main&volume=-5&pan=0&limiter={flip}&ceiling=-1&solo=on")
        ),
        "Main volume+Main balance+Main limiter|3|faders,faders,graph"
    );
    assert_eq!(posted(&st, "/api/mixer", "track=main"), "|0|");
    let s = snapshot(&st);
    assert_eq!(
        (s.main_db, s.main_strip.pan, s.main_strip.ceiling_db),
        (-5.0, 0.0, -1.0)
    );
    assert_eq!(s.main_strip.limiter, !on);
}

#[test]
fn the_track_routes_are_track_edits() {
    let st = mix();
    for (path, q, trace) in [
        ("/api/mute", "track=1", "Edit track|1|faders"),
        ("/api/arm", "track=1", "Edit track|1|graph,faders"),
        ("/api/rename", "track=1&name=Lead", "Edit track|1|faders"),
        (
            "/api/insert",
            "track=1&send=Out+3&return=In+3&latency=64",
            "Edit track|1|faders",
        ),
        ("/api/plugin", "track=1&print=on", "Edit track|1|faders"),
        ("/api/mute", "track=9", "|0|"),
    ] {
        assert_eq!(posted(&st, path, q), trace, "{path}?{q}");
    }
    let s = snapshot(&st);
    let t = &s.tracks[0];
    assert!(t.mute && t.arm && t.print);
    assert_eq!(t.name, "Lead");
    assert_eq!(t.insert.as_ref().map(|i| i.latency), Some(64));
}

#[test]
fn the_channel_strip_route_is_a_step_only_when_the_strip_changes() {
    let st = mix();
    assert_eq!(
        posted(&st, "/api/channel-strip", "track=1&comp=on&ratio=4"),
        "Channel strip|1|graph"
    );
    assert_eq!(
        posted(&st, "/api/channel-strip", "track=1&ratio=5"),
        "~|1|graph"
    );
    assert_eq!(posted(&st, "/api/channel-strip", "track=1&ratio=5"), "|0|");
    assert_eq!(
        posted(&st, "/api/channel-strip", "track=main&eq=on"),
        "Channel strip|1|graph"
    );
    assert_eq!(
        post(&st, "/api/channel-strip", "track=9&eq=on"),
        "409 Conflict"
    );
    assert_eq!(test_trace(&st), "|0|");
}

#[test]
fn the_automation_routes_are_steps_even_when_nothing_changes() {
    let st = mix();
    for (path, q, trace) in [
        (
            "/api/automation",
            "track=1&param=send:2&points=0:0.5,4:1:0.5",
            "Edit automation|1|lanes",
        ),
        (
            "/api/automation",
            "track=9&param=pan&points=",
            "Edit automation|1|lanes",
        ),
        ("/api/reenable", "", "Re-enable automation|1|lanes"),
        ("/api/automation-arm", "on=on", "|0|"),
    ] {
        assert_eq!(posted(&st, path, q), trace, "{path}?{q}");
    }
    assert_eq!(snapshot(&st).tracks[0].automation.len(), 2);
}

#[test]
fn a_plugin_parameter_by_the_route_or_a_knob_is_unsaved_work_but_no_step() {
    let st = mix();
    assert_eq!(
        posted(&st, "/api/plugin", "uid=7&op=param&index=0&value=0.5"),
        "|1|"
    );
    assert_eq!(posted(&st, "/api/knob", "cc=20&uid=7&index=0"), "|1|");
    midi_in(
        &st,
        &[MidiIn {
            msg: Msg::Expr {
                kind: crate::session::ExprKind::Cc(20),
                value: 0.25,
            },
            age: 0.0,
        }],
    );
    assert_eq!(test_trace(&st), "|1|");
    assert_eq!(snapshot(&st).can_undo, Some("Edit automation"));
    assert_eq!(
        post(&st, "/api/plugin", "uid=9&op=param&index=0&value=0.5"),
        "409 Conflict"
    );
    assert_eq!(test_trace(&st), "|0|");
}
