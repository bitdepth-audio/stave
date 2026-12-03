//! Clips: MIDI clips and their notes, importing audio, and moving,
//! splitting, duplicating and deleting clips.

use std::path::Path;

use serde_json::{json, Value};

use super::args::{
    clip, clip_ids, clip_span, need_id, need_num, need_text, new_clips, num, track, track_id,
};
use super::schema::{self, beat, object, string};
use super::Tool;
use crate::bloom::Bloom;
use crate::notes;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "add_midi_clip",
            "Add MIDI clip",
            "Make a MIDI clip on a MIDI track and return its id. It starts at start_beat (song beats) and lasts length_beats; notes are placed from the clip's start. A clip over existing clips on the track replaces the overlapped parts. The track needs an instrument plugin (add_plugin) to make sound. Example, a C major chord for one 4/4 bar: notes [{beat:0,length:4,note:\"C3\"},{beat:0,length:4,note:\"E3\"},{beat:0,length:4,note:\"G3\"}].",
            object(&[("track", schema::track("The MIDI track.")), ("start_beat", beat("Where the clip starts.")), ("length_beats", json!({ "type": "number", "exclusiveMinimum": 0, "description": "The clip's length in beats (4/4: 4 per bar)." })), ("notes", schema::notes())], &["track", "start_beat", "length_beats"]),
            add_midi_clip,
        ),
        Tool::new("set_notes", "Set notes", "Replace every note in a MIDI clip (an empty list clears it). Beats are from the clip's start.", object(&[("clip", schema::clip()), ("notes", schema::notes())], &["clip", "notes"]), set_notes).destructive(),
        Tool::new(
            "get_note_expression",
            "Get note expression",
            "Read one note's per-note expression: its pitch curve (semitones from the note), timbre and pressure (0-1), each a list of [beat, value] with beats from the note's start, plus its tuning and velocity. note is the note's index in the clip, counting notes in order of start, then key (as get_state lists them).",
            object(&[("clip", schema::clip()), ("note", schema::integer("The note's index in the clip (order of start, then key)."))], &["clip", "note"]),
            get_note_expression,
        ),
        Tool::new(
            "set_note_expression",
            "Set note expression",
            "Replace one lane of one note's per-note expression (MPE-style: only this note bends, brightens or swells; instruments that take per-note expression play it, others get MPE). points are [beat, value] pairs, beats from the note's start, linear between points and held before and after: pitch in semitones (a glide up a fifth over a beat: [[0,0],[1,7]]), timbre and pressure 0-1. An empty list clears the lane. Undoable.",
            object(&[("clip", schema::clip()), ("note", schema::integer("The note's index in the clip (order of start, then key).")), ("lane", schema::choice("Which curve.", &["pitch", "timbre", "pressure"])), ("points", schema::points())], &["clip", "note", "lane", "points"]),
            set_note_expression,
        ),
        Tool::new(
            "import_audio",
            "Import audio",
            "Import an audio file (WAV, AIFF, FLAC, MP3, M4A/AAC) as a clip at start_beat, on an audio track or on a new one named after the file. The audio is converted and copied into the project. Returns the clip id and its track.",
            object(&[("file", string("Absolute path of the audio file.")), ("track", schema::track("The audio track, or \"new\" (default) for a new track.")), ("start_beat", beat("Where the clip starts (default 0)."))], &["file"]),
            import_audio,
        ),
        Tool::new(
            "move_clip",
            "Move clip",
            "Move a clip to start_beat and/or onto another track of the same kind (audio to audio, MIDI to MIDI). Parts of clips it lands on are replaced.",
            object(&[("clip", schema::clip()), ("start_beat", beat("The new start (default: where it is).")), ("track", schema::track("The track to move it to (default: its own)."))], &["clip"]),
            move_clip,
        ),
        Tool::new("split_clip", "Split clip", "Split a clip in two at a song beat inside it; returns the two clips' ids (left keeps the original id).", object(&[("clip", schema::clip()), ("beat", beat("Where to split (must be inside the clip)."))], &["clip", "beat"]), split_clip),
        Tool::new(
            "duplicate_clip",
            "Duplicate clip",
            "Copy a clip (notes or audio) and return the copy's id. The copy goes right after the original unless start_beat says where; repeat to loop a part, e.g. a 4-bar clip duplicated 3 times fills 16 bars.",
            object(&[("clip", schema::clip()), ("start_beat", beat("Where the copy starts (default: right after the original)."))], &["clip"]),
            duplicate_clip,
        ),
        Tool::new("delete_clip", "Delete clip", "Delete a clip from its track (undoable with undo); other clips stay where they are.", object(&[("clip", schema::clip())], &["clip"]), delete_clip).destructive(),
    ]
}

/// A clip as tools return it.
fn placed(state: &Value, id: u64) -> Result<Value, String> {
    let (t, c) = clip(state, id as u32)?;
    let (a, b) = clip_span(state, c);
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    Ok(
        json!({ "clip": id, "track": t["id"], "start_beat": r(a), "end_beat": r(b), "position": super::view::bar_beat(state, a) }),
    )
}

fn midi_track(state: &Value, a: &Value) -> Result<u32, String> {
    let id = track_id(state, a, "track")?;
    let t = track(state, &json!(id))?;
    if t["kind"] != "midi" {
        return Err(format!(
            "track {id} \"{}\" is a {} track: MIDI clips go on MIDI tracks (add_track kind midi)",
            t["name"].as_str().unwrap_or(""),
            t["kind"].as_str().unwrap_or("")
        ));
    }
    Ok(id)
}

fn add_midi_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let tid = midi_track(&state, a)?;
    let start = need_num(a, "start_beat")?;
    let len = need_num(a, "length_beats")?;
    if start < 0.0 {
        return Err("start_beat must be 0 or more".into());
    }
    if len <= 0.0 {
        return Err("length_beats must be more than 0".into());
    }
    let ns = notes::parse_all(a.get("notes"))?;
    let past = ns.iter().filter(|n| n.beat >= len).count();
    let before = clip_ids(&state);
    let after = b.post(
        "/api/midi",
        &[
            ("track", tid.to_string()),
            ("start", start.to_string()),
            ("beats", len.to_string()),
            ("notes", notes::wire_all(&ns)),
        ],
    )?;
    let fresh = new_clips(&before, &after);
    let id = fresh
        .iter()
        .copied()
        .find(|id| {
            clip(&after, *id as u32).is_ok_and(|(t, c)| {
                t["id"].as_u64() == Some(u64::from(tid))
                    && (c["start"].as_f64().unwrap_or(-1.0) - start).abs() < 1e-9
            })
        })
        .ok_or("Bloom did not make the clip")?;
    send_expression(b, id, &ns)?;
    let mut out = placed(&after, id)?;
    out["notes"] = json!(ns.len());
    if past > 0 {
        out["warning"] = json!(format!("{past} note(s) start at or after the clip's end (beat {len} of the clip) and will not play"));
    }
    Ok(out)
}

fn set_notes(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    let (t, _) = clip(&state, id)?;
    if t["kind"] != "midi" {
        return Err(format!(
            "clip {id} is an audio clip: only MIDI clips hold notes"
        ));
    }
    let ns = notes::parse_all(a.get("notes").or(Some(&json!([]))))?;
    b.post(
        "/api/midi",
        &[("clip", id.to_string()), ("notes", notes::wire_all(&ns))],
    )?;
    send_expression(b, u64::from(id), &ns)?;
    Ok(json!({ "clip": id, "notes": ns.len() }))
}

/// Each note's per-note expression, after its notes are in clip `id`.
fn send_expression(b: &mut Bloom, id: u64, ns: &[notes::Note]) -> Result<(), String> {
    let order = notes::clip_order(ns);
    for (n, at) in ns.iter().zip(order) {
        for (lane, points) in &n.expression {
            b.post(
                "/api/note-expression",
                &[
                    ("clip", id.to_string()),
                    ("note", at.to_string()),
                    ("lane", lane.to_string()),
                    ("points", notes::wire_points(points)),
                ],
            )?;
        }
    }
    Ok(())
}

fn get_note_expression(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let note = need_num(a, "note")?;
    b.get(&format!("/api/note-expression?clip={id}&note={note}"))
}

fn set_note_expression(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let note = need_num(a, "note")?;
    if note < 0.0 || note.fract() != 0.0 {
        return Err(format!("note must be a note index (0, 1, …), not {note}"));
    }
    let lane = need_text(a, "lane")?;
    let Some(&(lane, lo, hi)) = notes::LANES.iter().find(|(l, ..)| *l == lane) else {
        return Err(format!(
            "lane must be pitch, timbre or pressure, not `{lane}`"
        ));
    };
    let points = notes::parse_points(lane, a.get("points").unwrap_or(&json!([])), lo, hi)?;
    b.post(
        "/api/note-expression",
        &[
            ("clip", id.to_string()),
            ("note", (note as u64).to_string()),
            ("lane", lane.to_string()),
            ("points", notes::wire_points(&points)),
        ],
    )
}

fn import_audio(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let file = need_text(a, "file")?;
    if !Path::new(&file).is_absolute() {
        return Err(format!("file must be an absolute path, not `{file}`"));
    }
    if !Path::new(&file).is_file() {
        return Err(format!("no file at {file}"));
    }
    let state = b.state()?;
    let target = match a.get("track").filter(|v| !v.is_null()) {
        None => "new".to_string(),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("new") => "new".to_string(),
        Some(r) => {
            let t = track(&state, r)?;
            if t["kind"] != "audio" {
                return Err(format!(
                    "track {} is a {} track: audio goes on audio tracks (or pass \"new\")",
                    t["id"],
                    t["kind"].as_str().unwrap_or("")
                ));
            }
            t["id"].to_string()
        }
    };
    let at = num(a, "start_beat")?.unwrap_or(0.0).max(0.0);
    let r = b.post(
        "/api/import",
        &[("track", target), ("file", file), ("beat", at.to_string())],
    )?;
    let id = r["clip"]
        .as_u64()
        .ok_or("Bloom did not say which clip it made")?;
    placed(&b.state()?, id)
}

fn move_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    let (t, c) = clip(&state, id)?;
    let start = num(a, "start_beat")?.unwrap_or(c["start"].as_f64().unwrap_or(0.0));
    if start < 0.0 {
        return Err("start_beat must be 0 or more".into());
    }
    let to = match a.get("track").filter(|v| !v.is_null()) {
        Some(r) => {
            let dest = track(&state, r)?;
            if dest["kind"] != t["kind"] {
                return Err(format!(
                    "clip {id} is on a {} track and cannot move to {} track {}",
                    t["kind"].as_str().unwrap_or(""),
                    dest["kind"].as_str().unwrap_or(""),
                    dest["id"]
                ));
            }
            dest["id"].as_u64().unwrap_or(0)
        }
        None => t["id"].as_u64().unwrap_or(0),
    };
    let after = b.post(
        "/api/clip",
        &[
            ("clip", id.to_string()),
            ("op", "move".into()),
            ("track", to.to_string()),
            ("start", start.to_string()),
        ],
    )?;
    placed(&after, u64::from(id))
        .map_err(|_| format!("Bloom did not move clip {id} (is the track frozen?)"))
}

fn split_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let at = need_num(a, "beat")?;
    let state = b.state()?;
    let (_, c) = clip(&state, id)?;
    let (s, e) = clip_span(&state, c);
    if !(s < at && at < e) {
        return Err(format!(
            "beat {at} is not inside clip {id} (beats {s} to {e})"
        ));
    }
    let before = clip_ids(&state);
    let after = b.post(
        "/api/clip",
        &[
            ("clip", id.to_string()),
            ("op", "split".into()),
            ("at", at.to_string()),
        ],
    )?;
    let right = new_clips(&before, &after)
        .first()
        .copied()
        .ok_or_else(|| format!("Bloom did not split clip {id} (is the track frozen?)"))?;
    Ok(json!({ "left": placed(&after, u64::from(id))?, "right": placed(&after, right)? }))
}

fn duplicate_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    clip(&state, id)?;
    let before = clip_ids(&state);
    let after = b.post(
        "/api/clip",
        &[("clip", id.to_string()), ("op", "duplicate".into())],
    )?;
    let copy = new_clips(&before, &after)
        .first()
        .copied()
        .ok_or_else(|| format!("Bloom did not duplicate clip {id} (is the track frozen?)"))?;
    let after = match num(a, "start_beat")? {
        Some(at) => {
            let (t, _) = clip(&after, copy as u32)?;
            let track = t["id"].to_string();
            b.post(
                "/api/clip",
                &[
                    ("clip", copy.to_string()),
                    ("op", "move".into()),
                    ("track", track),
                    ("start", at.max(0.0).to_string()),
                ],
            )?
        }
        None => after,
    };
    placed(&after, copy)
}

fn delete_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    clip(&state, id)?;
    let after = b.post(
        "/api/clip",
        &[("clip", id.to_string()), ("op", "delete".into())],
    )?;
    if clip(&after, id).is_ok() {
        return Err(format!(
            "Bloom did not delete clip {id} (is the track frozen?)"
        ));
    }
    Ok(json!({ "deleted": id }))
}
