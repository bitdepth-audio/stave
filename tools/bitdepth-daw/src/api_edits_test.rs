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

/// The faders move as the window's do (it used to return 200 with the
/// envelope still playing over the new level, a step a call), and the
/// rest of the track is edited only where it changes.
#[test]
fn the_mixer_route_moves_the_faders_as_the_window_does_and_edits_the_rest_on_change() {
    let st = mix();
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&volume=-6"),
        "Change parameter|1|lanes,faders"
    );
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&volume=-12"),
        "~|1|lanes,faders",
        "a run of calls is one step"
    );
    assert_eq!(posted(&st, "/api/mixer", "track=1&volume=-12"), "|0|");
    let s = snapshot(&st);
    assert!((s.tracks[0].volume_db + 12.0).abs() < 1e-4);
    assert!(s.overridden, "the level moves: the envelope stops playing");
    for (q, trace) in [
        ("track=1", "|0|"),
        (
            "track=1&pan=0.5&solo=on&send=2:-12&output=Out+3-4",
            "Change parameter+Change parameter+Edit track|3|lanes,faders,lanes,faders,faders",
        ),
        ("track=1&solo=true&output=Out+3-4", "|0|"),
        ("track=1&monitor=in", "Edit track|1|graph,faders"),
        ("track=1&pre=on", "Edit track|1|graph,faders"),
        ("track=1&input=In+1", "Set hardware input|1|graph,faders"),
        ("track=1&input=In+1", "|0|"),
        (
            "track=1&input=In+2&volume=3",
            "Set hardware input+Change parameter|2|graph,faders,lanes,faders",
        ),
    ] {
        assert_eq!(posted(&st, "/api/mixer", q), trace, "{q}");
    }
    let s = snapshot(&st);
    let t = &s.tracks[0];
    assert_eq!((t.pan, t.solo, t.pre), (0.5, true, true));
    assert!((t.volume_db - 3.0).abs() < 1e-4);
    assert!((t.sends[&2] + 12.0).abs() < 1e-4);
    assert_eq!(t.output.as_deref(), Some("Out 3-4"));
    assert_eq!(t.input.as_deref(), Some("In 2"));
    // The fader's law: above its top is its top; a send at its bottom is off.
    assert_eq!(
        posted(&st, "/api/mixer", "track=1&send=2:-70&volume=40"),
        "~+Change parameter|2|lanes,faders,lanes,faders"
    );
    let s = snapshot(&st);
    assert!(s.tracks[0].sends.is_empty() && s.tracks[0].solo);
    assert_eq!(s.tracks[0].volume_db, 6.0);
    for bad in [
        "volume=-6",
        "track=1&volume=loud",
        "track=1&send=2",
        "track=1&solo=maybe",
        "track=1&monitor=sometimes",
        "track=x&volume=3",
    ] {
        assert_eq!(post(&st, "/api/mixer", bad), "400 Bad Request", "{bad}");
        assert_eq!(test_trace(&st), "|0|", "{bad}");
    }
    for missing in ["track=9&volume=3", "track=9&solo=on", "track=9"] {
        assert_eq!(post(&st, "/api/mixer", missing), "409 Conflict");
        assert_eq!(test_trace(&st), "|0|", "{missing}");
    }
}

/// A value that is given and cannot be read is refused before anything
/// changes. (`metronome=yes` turned the metronome off, `latency=abc` was
/// 0 frames, `level=loud` captured at -18 dBFS, `print=true` was off.)
#[test]
fn a_value_that_cannot_be_read_is_a_bad_request_and_changes_nothing() {
    let st = mix();
    let before = serde_json::to_string(&snapshot(&st).tracks).unwrap();
    for (path, q) in [
        ("/api/transport", "metronome=maybe"),
        ("/api/transport", "loop=2"),
        ("/api/transport", "num=4.5"),
        ("/api/transport", "bpm=fast"),
        ("/api/insert", "track=1&send=Out+3&return=In+3&latency=abc"),
        ("/api/capture", "level=loud"),
        ("/api/capture", "kind=amp"),
        ("/api/plugin", "track=1&print=loud"),
        ("/api/plugin", "uid=7&op=preset&index=first"),
        ("/api/plugin", "uid=7&op=param&index=0&value=half"),
        ("/api/plugin", "uid=seven&op=bypass"),
        ("/api/knob", "cc=20&uid=7&index=0&lo=low"),
        ("/api/midi", "track=1&start=0&beats=4&notes=0:1:60:loud"),
        // A fifth field is the tuning (semitones); a sixth is too many.
        (
            "/api/midi",
            "track=1&start=0&beats=4&notes=0:1:60:0.8:sharp",
        ),
        ("/api/midi", "track=1&start=0&beats=4&notes=0:1:60:0.8:0:9"),
        ("/api/automation-arm", ""),
        ("/api/automation-arm", "on=1"),
        ("/api/project/recover", ""),
        ("/api/low-latency", "on=1"),
        ("/api/freeze", "track=1&on=maybe"),
        ("/api/nam", "stack=maybe"),
        ("/api/clip", "clip=1&op=move&track=x&start=0"),
        ("/api/clip", "clip=1&op=fade&in=long"),
        ("/api/clip", "clip=1&op=duplicate&start=soon"),
        ("/api/buffer", "frames=many"),
        ("/api/start", "beat=nan"),
        ("/api/import", "file=x.wav&beat=soon"),
    ] {
        assert_eq!(post(&st, path, q), "400 Bad Request", "{path}?{q}");
        assert_eq!(test_trace(&st), "|0|", "{path}?{q}");
    }
    assert_eq!(
        serde_json::to_string(&snapshot(&st).tracks).unwrap(),
        before
    );
    assert!(!snapshot(&st).transport.metronome);
    assert_eq!(post(&st, "/api/transport", "metronome=yes"), "200 OK");
    assert!(snapshot(&st).transport.metronome);
    assert_eq!(post(&st, "/api/plugin", "track=1&print=true"), "200 OK");
    assert!(snapshot(&st).tracks[0].print);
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
        ("/api/rename", "track=1&name=Lead", "|0|"),
        (
            "/api/insert",
            "track=1&send=Out+3&return=In+3&latency=64",
            "Edit track|1|faders",
        ),
        ("/api/plugin", "track=1&print=on", "Edit track|1|faders"),
    ] {
        assert_eq!(posted(&st, path, q), trace, "{path}?{q}");
    }
    for (path, q) in [
        ("/api/mute", "track=9"),
        ("/api/arm", "track=9"),
        ("/api/rename", "track=9&name=Lead"),
        ("/api/insert", "track=9&send=Out+3&return=In+3"),
        ("/api/plugin", "track=9&print=on"),
    ] {
        assert_eq!(post(&st, path, q), "409 Conflict", "{path}?{q}");
        assert_eq!(test_trace(&st), "|0|", "{path}?{q}");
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
fn an_automation_route_is_a_step_when_the_envelope_changes() {
    let st = mix();
    for (path, q, trace) in [
        (
            "/api/automation",
            "track=1&param=send:2&points=0:0.5,4:1:0.5",
            "Edit automation|1|lanes",
        ),
        (
            "/api/automation",
            "track=1&param=send:2&points=0:0.5,4:1:0.5",
            "|0|",
        ),
        ("/api/automation", "track=1&param=pan&points=", "|0|"),
        ("/api/reenable", "", "Re-enable automation|1|lanes"),
        ("/api/automation-arm", "on=on", "|0|"),
    ] {
        assert_eq!(posted(&st, path, q), trace, "{path}?{q}");
    }
    assert_eq!(snapshot(&st).tracks[0].automation.len(), 2);
    assert_eq!(
        post(&st, "/api/automation", "track=9&param=pan&points="),
        "409 Conflict"
    );
    assert_eq!(test_trace(&st), "|0|");
    assert_eq!(
        post(&st, "/api/automation", "track=1&param=tempo&points=0:1"),
        "400 Bad Request"
    );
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
            source: 1,
            time: 0,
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

/// Group and ungroup by the API: one step each, the selection by
/// `select?track=1,2`, a refusal as a 409 that changes nothing.
#[test]
fn the_group_routes_group_ungroup_and_select_several_tracks() {
    let st = test_shared(vec![
        Track::new(10, Kind::Audio, "Gtr".into()),
        Track::new(11, Kind::Midi, "Keys".into()),
        Track::new(12, Kind::Return, "Verb".into()),
    ]);
    test_trace(&st);
    assert_eq!(post(&st, "/api/select", "track=10,11"), "200 OK");
    assert_eq!(snapshot(&st).selected_tracks, [10, 11]);
    assert!(state_json(&st).contains(r#""selected_tracks":[10,11]"#));
    let made = post_json(&st, "/api/group", Query(""), &[]).unwrap();
    assert_eq!(made, r#"{"group":1}"#);
    assert_eq!(test_trace(&st), "Group tracks|1|graph,faders");
    let kinds: Vec<(u32, Option<u32>)> = snapshot(&st)
        .tracks
        .iter()
        .map(|t| (t.id, t.group))
        .collect();
    assert_eq!(kinds, [(1, None), (10, Some(1)), (11, Some(1)), (12, None)]);
    assert_eq!(post(&st, "/api/fold", "track=1&on=on"), "200 OK");
    assert!(snapshot(&st).tracks[0].folded);
    assert_eq!(
        post(&st, "/api/group", "track=12"),
        "409 Conflict",
        "a return"
    );
    assert_eq!(post(&st, "/api/group", "track=x"), "400 Bad Request");
    assert_eq!(
        post(&st, "/api/ungroup", "track=10"),
        "409 Conflict",
        "not a group"
    );
    test_trace(&st);
    let freed = post_json(&st, "/api/ungroup", Query("track=1"), &[]).unwrap();
    assert_eq!(freed, r#"{"tracks":[10,11]}"#);
    assert_eq!(test_trace(&st), "Ungroup tracks|1|graph,faders");
    assert_eq!(snapshot(&st).tracks.len(), 3);
    assert_eq!(post(&st, "/api/track", "kind=group"), "200 OK");
    assert!(snapshot(&st).tracks.iter().any(|t| t.kind == Kind::Group));
}

/// A copy sent to a beat goes straight there, in one undo step. (It could
/// only land right after the original, so placing one elsewhere took a
/// move, and what it covered on the way was lost.)
#[test]
fn a_duplicate_with_a_start_leaves_the_clips_after_the_original_alone() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    // A in bars 1-4, B in bars 5-8.
    for q in [
        "track=1&start=0&beats=16&notes=0:1:60",
        "track=1&start=16&beats=16&notes=0:1:72",
    ] {
        assert_eq!(post(&st, "/api/midi", q), "200 OK");
    }
    let clips = || -> Vec<(u32, f64, f64, u8)> {
        snapshot(&st).tracks[0]
            .clips
            .iter()
            .map(|c| (c.id, c.start, c.length, c.notes[0].key))
            .collect()
    };
    let before = clips();
    let (a, b) = (before[0], before[1]);

    let to_bar_9 = format!("clip={}&op=duplicate&start=32", a.0);
    assert_eq!(post(&st, "/api/clip", &to_bar_9), "200 OK");
    let after = clips();
    assert_eq!(after[..2], [a, b], "A and B are as they were");
    assert_eq!(after.len(), 3);
    assert_eq!((after[2].1, after[2].2, after[2].3), (32.0, 16.0, 60));

    assert_eq!(post(&st, "/api/undo", ""), "200 OK");
    assert_eq!(clips(), before, "one step");

    // Without a start it still goes right after the original, over B.
    let next = format!("clip={}&op=duplicate", a.0);
    assert_eq!(post(&st, "/api/clip", &next), "200 OK");
    let after = clips();
    assert_eq!(after.len(), 2);
    assert_eq!((after[1].1, after[1].3), (16.0, 60));
}
