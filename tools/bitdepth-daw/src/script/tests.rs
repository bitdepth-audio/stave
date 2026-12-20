//! Comprehensive tests for Bloom's sandboxed JavaScript engine, DAW object model,
//! atomic single-undo transactions, dry-run previews, rollback guarantees,
//! uncatchable resource limits, and HTTP/offline endpoints.

use serde_json::{json, Value};

use super::*;
use crate::session::{Kind, Track};
use crate::studio::{self, redo, snapshot, test_shared, undo};

fn eval(st: &studio::Shared, code: &str) -> ScriptOutput {
    run(st, ScriptRequest::new(code)).unwrap_or_else(|e| panic!("script failed: {e:?}"))
}

#[test]
fn js_language_features_closures_destructuring_and_builtins_work() {
    let st = test_shared(Vec::new());
    let out = eval(
        &st,
        r#"
        // Function hoisting + closures + default & rest params + destructuring + templates
        const base = addAll(10, 1, 2, 3);
        function addAll(start = 0, ...nums) {
            return nums.reduce((acc, x) => acc + x, start);
        }

        const makeCounter = (init = 0) => {
            let n = init;
            return (step = 1) => { n += step; return n; };
        };
        const next = makeCounter(5);
        const seq = [next(), next(3), next()];

        const { a, b: renamed = 42, ...restObj } = { a: 7, c: 9, in: 0.25 };
        const [first, , third = 99, ...tail] = [10, 20, undefined, 40, 50];

        const msg = `sum=${base} seq=${seq.join("-")} fadeIn=${restObj.in}`;
        const opt = null?.foo?.bar ?? "fallback";
        const clamped = Math.clamp(15, 0, 10);
        const parsed = JSON.parse(JSON.stringify({ ok: true, n: clamped }));

        console.log("hello", base);
        return { base, seq, a, renamed, restC: restObj.c, first, third, tail, msg, opt, parsed };
        "#,
    );
    assert!(
        !out.committed,
        "pure computation does not create a studio commit"
    );
    assert_eq!(out.logs, vec!["hello 16"]);
    assert_eq!(
        out.result,
        json!({
            "base": 16,
            "seq": [6, 9, 10],
            "a": 7,
            "renamed": 42,
            "restC": 9,
            "first": 10,
            "third": 99,
            "tail": [40, 50],
            "msg": "sum=16 seq=6-9-10 fadeIn=0.25",
            "opt": "fallback",
            "parsed": { "ok": true, "n": 10 }
        })
    );
}

#[test]
fn daw_primitives_build_arrangement_and_commit_as_one_undo_step() {
    let mut ret = Track::new(1, Kind::Return, "Verb".into());
    ret.volume_db = -3.0;
    let st = test_shared(vec![ret]);

    let mut req = ScriptRequest::new(
        r#"
        daw.setTempo(args.bpm);
        daw.setTimeSignature(4, 4);
        daw.setLoop(0, 16, true);
        daw.main.setVolume(-1.5).setLimiter(true, -0.5);
        daw.main.setStrip({ eq: true, bands: [1, 0, -1, 0, 1.5, 2], comp: true, threshold: -16, ratio: 2.5 });

        const verb = daw.requireTrack("Verb");
        const keys = daw.addMidiTrack({ name: "Rhodes", volumeDb: -4.5, pan: -0.2 });
        keys.setSend(verb, -12);
        keys.setStrip({ eq: true, bands: [-3, -1, 0, 1, 2, 0.5] });

        const prog = [
            [0,  music.chord("C3", "min7")],
            [4,  music.chord("F3", "7", -1)],
            [8,  music.chord("Ab2", "maj7")],
            [12, music.chord("G2", "7")],
        ];
        const notes = [];
        for (const [beat, chord] of prog) {
            chord.forEach((key, idx) => {
                notes.push(daw.note(beat + idx * 0.05, 3.5, key, 0.78));
            });
        }
        const clip = keys.addMidiClip(0, 16, notes, "Chords");
        clip.addSustain(0, true).addSustain(15.5, false).addModWheel ? null : clip.addCc(0, 1, 0.4);

        // Split into two 8-beat halves and transpose the second half up an octave.
        const [firstHalf, secondHalf] = clip.split(8);
        secondHalf.transposeNotes(12).quantizeNotes(0.25, 0.5);

        keys.automate("volume", [
            { beat: 0, value: -18, curve: -0.25 },
            { beat: 8, value: -4.5 },
        ]);
        keys.automate({ send: verb }, [[0, -24], [16, -9]]);

        return {
            bpm: daw.transport.bpm,
            trackId: keys.id,
            clips: keys.clips().map(c => ({ id: c.id, start: c.start, end: c.end, notes: c.notes().length })),
            sendDb: keys.sends()[String(verb.id)],
            volPoints: keys.automation("volume").points.length,
        };
        "#,
    );
    req.args = json!({ "bpm": 124 });
    let out = run(&st, req).unwrap();
    assert!(out.committed);
    assert_eq!(out.result["bpm"], 124.0);
    assert_eq!(out.result["sendDb"], -12.0);
    assert_eq!(out.result["volPoints"], 2);
    assert_eq!(out.result["clips"].as_array().unwrap().len(), 2);

    // Inspect committed Studio state.
    let snap = snapshot(&st);
    assert_eq!(snap.transport.tempo, 124.0);
    assert!(snap.transport.looping);
    assert_eq!(snap.main_db, -1.5);
    assert_eq!(snap.main_strip.ceiling_db, -0.5);
    assert_eq!(
        snap.tracks.len(),
        2,
        "Rhodes inserted before Return track Verb"
    );
    assert_eq!(snap.tracks[0].name, "Rhodes");
    assert_eq!(snap.tracks[0].clips.len(), 2);
    assert_eq!(snap.can_undo, Some("Run script"));

    // One single undo step restores the entire session prior to the script!
    undo(&st);
    let undone = snapshot(&st);
    assert_eq!(undone.tracks.len(), 1);
    assert_eq!(undone.tracks[0].name, "Verb");
    assert_eq!(undone.transport.tempo, 120.0);
    assert_eq!(undone.main_db, 0.0);
    assert!(
        undone.can_undo.is_none(),
        "entire multi-step script was exactly one undo step"
    );

    // Redo brings the entire scripted session back!
    redo(&st);
    let redone = snapshot(&st);
    assert_eq!(redone.tracks.len(), 2);
    assert_eq!(redone.tracks[0].name, "Rhodes");
    assert_eq!(redone.transport.tempo, 124.0);
}

#[test]
fn errors_and_dry_run_leave_session_completely_untouched() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Lead".into())]);

    // 1. Dry-run executes and reports mutations, but commits nothing.
    let mut dry = ScriptRequest::new(
        r#"
        daw.setTempo(140);
        const bass = daw.addMidiTrack("Bass");
        bass.addMidiClip(0, 4, [daw.note(0, 1, "C2", 0.9)]);
        return { tracks: daw.tracks().map(t => t.name) };
        "#,
    );
    dry.dry_run = true;
    let dry_out = run(&st, dry).unwrap();
    assert!(dry_out.dry_run && !dry_out.committed);
    assert_eq!(dry_out.result["tracks"], json!(["Lead", "Bass"]));
    assert_eq!(dry_out.mutations.len(), 3);
    let snap = snapshot(&st);
    assert_eq!(snap.tracks.len(), 1);
    assert_eq!(snap.transport.tempo, 120.0);
    assert!(snap.can_undo.is_none());

    // 2. Runtime / DAW error halfway through rolls back all earlier mutations.
    let err = run(
        &st,
        ScriptRequest::new(
            r#"
            daw.setTempo(132);
            const t = daw.addMidiTrack("Temp");
            t.addMidiClip(0, 4, [daw.note(0, 1, "C3")]);
            daw.setTempo(NaN); // invalid -> aborts whole transaction
            "#,
        ),
    )
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Daw);
    assert_eq!(err.line, Some(5));
    let snap = snapshot(&st);
    assert_eq!(snap.tracks.len(), 1);
    assert_eq!(snap.tracks[0].name, "Lead");
    assert_eq!(snap.transport.tempo, 120.0);
    assert!(snap.can_undo.is_none());
}

#[test]
fn sandbox_resource_limits_cannot_be_caught_or_bypassed() {
    let st = test_shared(Vec::new());

    // 1. Infinite loop wrapped in `try / catch` still aborts immediately when `max_steps` hits.
    let mut loop_req = ScriptRequest::new(
        r#"
        daw.addMidiTrack("ShouldRollback");
        try {
            while (true) {}
        } catch (e) {
            while (true) {}
        }
        "#,
    );
    loop_req.limits.max_steps = 500;
    let err = run(&st, loop_req).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit);
    assert!(
        snapshot(&st).tracks.is_empty(),
        "rolled back after fuel exhaustion"
    );

    // 2. Deep recursion hits `max_call_depth` even inside `try / catch`.
    let mut rec_req = ScriptRequest::new(
        "function boom(n) { try { return boom(n + 1); } catch { return 0; } } boom(0);",
    );
    rec_req.limits.max_call_depth = 16;
    let err = run(&st, rec_req).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit);
    assert!(err.error.contains("call stack"));

    // 3. String memory bomb is stopped before allocating.
    let mut str_req = ScriptRequest::new(r#"return "abcd".repeat(100000);"#);
    str_req.limits.max_string_bytes = 4096;
    let err = run(&st, str_req).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit);

    // 4. Heap allocation bomb is stopped cleanly.
    let mut heap_req = ScriptRequest::new("const a = [1, 2]; while (true) { a.push(...a); }");
    heap_req.limits.max_heap_items = 512;
    let err = run(&st, heap_req).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit);

    // 5. Mutation flood is capped.
    let mut mut_req =
        ScriptRequest::new("for (let i = 0; i < 100; i++) daw.addMidiTrack(`T${i}`);");
    mut_req.limits.max_mutations = 10;
    let err = run(&st, mut_req).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit);
    assert!(snapshot(&st).tracks.is_empty());

    // 6. Blocked host operations throw clear sandbox errors.
    for blocked in [
        "daw.record()",
        "daw.setDevice('Built-in')",
        "daw.openProject('/tmp')",
        "daw.exportAudio()",
    ] {
        let e = run(&st, ScriptRequest::new(blocked)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Daw, "{blocked}");
        assert!(e.error.contains("blocked"), "{blocked}: {}", e.error);
    }

    // 7. Circular return values fail cleanly instead of overflowing the Rust stack.
    let circ = run(
        &st,
        ScriptRequest::new("const a = {}; a.self = a; return a;"),
    )
    .unwrap_err();
    assert_eq!(circ.kind, ErrorKind::Runtime);
    assert!(circ.error.contains("circular"));
}

#[test]
fn http_api_and_offline_project_round_trip() {
    let dir = std::env::temp_dir().join(format!("bitdepth-scripts-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let st = studio::script::open_offline(dir.clone()).unwrap();

    let send = |method: &str, target: &str, body: &str| -> (u16, Value) {
        let (status, _ct, resp_body) = crate::api::dispatch(&st, method, target, body.as_bytes());
        let code: u16 = status.split_whitespace().next().unwrap().parse().unwrap();
        (code, serde_json::from_str(&resp_body).unwrap())
    };

    // 1. GET /api/script returns schema documentation.
    let (status, schema) = send("GET", "/api/script", "");
    assert_eq!(status, 200);
    assert!(schema["objects"]["daw"].is_array());

    // 2. POST /api/script?dry_run=on with raw JS body previews without committing.
    let (status, dry_res) = send(
        "POST",
        "/api/script?dry_run=on",
        "const t = daw.addMidiTrack('Preview'); return t.name;",
    );
    assert_eq!(status, 200);
    assert_eq!(dry_res["dry_run"], true);
    assert_eq!(dry_res["committed"], false);
    assert_eq!(dry_res["result"], "Preview");

    // 3. POST /api/script with JSON body commits atomically.
    let payload = json!({
        "code": "daw.transport.bpm = args.bpm; const t = daw.addMidiTrack(' Arp '); t.name = t.name.trim(); const c = t.addMidiClip(0, 4, [[0, 0.5, 'C3', 100], [0.5, 0.5, 'E3', 90]]); return { id: t.id, name: t.name, notes: c.notes().length };",
        "args": { "bpm": 128 }
    })
    .to_string();
    let (status, live_res) = send("POST", "/api/script", &payload);
    assert_eq!(status, 200);
    assert_eq!(live_res["committed"], true);
    assert_eq!(live_res["result"]["name"], "Arp");
    assert_eq!(live_res["result"]["notes"], 2);

    // 4. Persist offline and reopen to verify session.json integrity.
    studio::script::save_offline(&st).unwrap();
    let reopened = studio::script::open_offline(dir.clone()).unwrap();
    let snap = snapshot(&reopened);
    assert_eq!(snap.transport.tempo, 128.0);
    assert!(snap
        .tracks
        .iter()
        .any(|t| t.name == "Arp" && t.clips.len() == 1 && t.clips[0].notes.len() == 2));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn scripts_group_fold_and_ungroup_tracks_in_one_undo_step() {
    let st = test_shared(vec![
        Track::new(10, Kind::Audio, "Gtr".into()),
        Track::new(11, Kind::Midi, "Keys".into()),
        Track::new(12, Kind::Return, "Verb".into()),
    ]);
    let out = eval(
        &st,
        r#"
        const g = daw.groupTracks(["Gtr", daw.track("Keys")]);
        g.rename("Band");
        g.setFolded(true);
        const inner = daw.groupTracks([daw.track("Keys")]);
        const kids = g.children().map(t => t.name);
        const parent = daw.track("Keys").group.name;
        return { group: g.kind, isGroup: g.isGroup, folded: g.folded, kids, parent, innerParent: inner.group.id === g.id };
        "#,
    );
    assert!(out.committed);
    assert_eq!(
        out.result,
        json!({ "group": "group", "isGroup": true, "folded": true, "kids": ["Gtr", "Group"], "parent": "Group", "innerParent": true })
    );
    let s = snapshot(&st);
    let rows: Vec<(&str, Option<u32>)> = s
        .tracks
        .iter()
        .map(|t| (t.name.as_str(), t.group))
        .collect();
    let g = s.tracks[0].id;
    let inner = s.tracks[2].id;
    assert_eq!(
        rows,
        [
            ("Band", None),
            ("Gtr", Some(g)),
            ("Group", Some(g)),
            ("Keys", Some(inner)),
            ("Verb", None)
        ]
    );
    assert_eq!(
        undo(&st),
        Some("Run script"),
        "the whole script is one step"
    );
    assert_eq!(snapshot(&st).tracks.len(), 3);
    assert!(redo(&st).is_some());
    let out = eval(
        &st,
        r#"return daw.ungroupTracks([daw.track("Band")]).map(t => t.name);"#,
    );
    assert_eq!(out.result, json!(["Gtr", "Group"]));
    let s = snapshot(&st);
    assert!(s.tracks.iter().all(|t| t.name != "Band"));
    // A return cannot be grouped: the script fails and nothing changes.
    let refused = run(&st, ScriptRequest::new(r#"daw.groupTracks(["Verb"]);"#));
    assert!(refused.is_err());
    assert_eq!(snapshot(&st).tracks.len(), s.tracks.len());
}
