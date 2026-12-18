//! Bloom's state as an assistant reasons over it: a compact JSON summary
//! (beats everywhere, ids for every handle) and a plain-text description
//! of the arrangement.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::args::{clip_span, tempo, tracks};
use crate::notes;

/// Rounded to a thousandth of a beat (or dB).
fn r(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Beats per bar.
fn bar_beats(state: &Value) -> f64 {
    let t = &state["transport"];
    let (num, den) = (
        t["num"].as_f64().unwrap_or(4.0),
        t["den"].as_f64().unwrap_or(4.0),
    );
    (num * 4.0 / den.max(1.0)).max(0.25)
}

/// "bar.beat" (1-based) of a beat.
pub fn bar_beat(state: &Value, beat: f64) -> String {
    let per = bar_beats(state);
    let bar = (beat / per).floor();
    format!("{}.{}", bar as i64 + 1, r(beat - bar * per + 1.0))
}

/// Where the last clip ends, in beats.
pub fn song_end(state: &Value) -> f64 {
    tracks(state)
        .iter()
        .flat_map(|t| t["clips"].as_array().into_iter().flatten())
        .map(|c| clip_span(state, c).1)
        .fold(0.0, f64::max)
}

fn track_name(state: &Value, id: u64) -> String {
    tracks(state)
        .iter()
        .find(|t| t["id"].as_u64() == Some(id))
        .and_then(|t| t["name"].as_str())
        .unwrap_or("?")
        .to_string()
}

fn clip_summary(state: &Value, c: &Value, with_notes: bool) -> Value {
    let (a, b) = clip_span(state, c);
    let mut v = json!({ "id": c["id"], "name": c["name"], "start_beat": r(a), "end_beat": r(b), "length_beats": r(b - a), "position": bar_beat(state, a) });
    let file = c["file"].as_str().unwrap_or("");
    if file.is_empty() {
        let ns = c["notes"].as_array().map_or(&[][..], Vec::as_slice);
        v["type"] = json!("midi");
        v["note_count"] = json!(ns.len());
        if with_notes {
            v["notes"] = ns.iter().map(notes::describe).collect();
        }
    } else {
        v["type"] = json!("audio");
        v["file"] = json!(file);
    }
    v
}

/// The compact summary `get_state` returns.
pub fn summary(state: &Value, with_notes: bool, scratch: Option<&Path>) -> Value {
    let t = &state["transport"];
    let folder = state["folder"].as_str().unwrap_or("");
    let is_scratch = scratch.is_some_and(|s| Path::new(folder) == s);
    let tempo = tempo(state);
    let list: Vec<Value> = tracks(state)
        .iter()
        .map(|tr| {
            let sends: Vec<Value> = tr["sends"].as_object().into_iter().flatten().map(|(id, db)| json!({ "return": id.parse::<u64>().unwrap_or(0), "return_name": track_name(state, id.parse().unwrap_or(0)), "db": db })).collect();
            let plugins: Vec<Value> = tr["inserts"].as_array().into_iter().flatten().map(|i| json!({ "uid": i["uid"], "name": i["name"], "bypassed": i["bypass"] })).collect();
            let automation: Vec<Value> = tr["automation"].as_array().into_iter().flatten().filter(|e| e["points"].as_array().is_some_and(|p| !p.is_empty())).map(|e| json!({ "param": e["param"], "points": e["points"].as_array().map_or(0, Vec::len), "enabled": e["enabled"] })).collect();
            let mut v = json!({
                "id": tr["id"], "name": tr["name"], "kind": tr["kind"],
                "volume_db": tr["volume_db"], "pan": tr["pan"], "mute": tr["mute"], "solo": tr["solo"],
                "plugins": plugins,
                "clips": tr["clips"].as_array().into_iter().flatten().map(|c| clip_summary(state, c, with_notes)).collect::<Vec<_>>(),
            });
            if !sends.is_empty() {
                v["sends"] = json!(sends);
            }
            if !automation.is_empty() {
                v["automation"] = json!(automation);
            }
            if tr.get("frozen").is_some_and(|f| !f.is_null()) {
                v["frozen"] = json!(true);
            }
            if let Some(g) = tr.get("group").filter(|g| !g.is_null()) {
                v["group"] = g.clone();
            }
            if tr["folded"] == json!(true) {
                v["folded"] = json!(true);
            }
            v
        })
        .collect();
    let mut out = json!({
        "project": { "folder": folder, "unsaved_changes": state["dirty"], "scratch": is_scratch },
        "tempo": tempo,
        "time_signature": format!("{}/{}", t["num"].as_u64().unwrap_or(4), t["den"].as_u64().unwrap_or(4)),
        "beats_per_bar": bar_beats(state),
        "loop": { "on": t["loop"], "start_beat": t["loop_start"], "length_beats": t["loop_len"] },
        "transport": if state["busy"].as_str().unwrap_or("").is_empty() { "stopped" } else { state["busy"].as_str().unwrap_or("") },
        "playhead_beat": r(state["position"].as_f64().unwrap_or(0.0) * tempo / 60.0),
        "start_marker_beat": t["start"],
        "main_volume_db": state["main_db"],
        "song_end_beat": r(song_end(state)),
        "tracks": list,
        "undo": state["undo"],
        "redo": state["redo"],
    });
    if is_scratch {
        out["project"]["note"] = json!("This is a scratch project in a temporary folder: call new_project (or save_project with dir) to keep this work.");
    }
    if let Some(e) = state["error"].as_str() {
        out["bloom_message"] = json!(e);
    }
    out
}

/// One character per bar: `#` where a clip plays, `.` where none does.
fn lane(state: &Value, tr: &Value, bars: usize) -> String {
    let per = bar_beats(state);
    let spans: Vec<(f64, f64)> = tr["clips"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| clip_span(state, c))
        .collect();
    (0..bars)
        .map(|b| {
            if spans
                .iter()
                .any(|(s, e)| *s < (b as f64 + 1.0) * per && *e > b as f64 * per)
            {
                '#'
            } else {
                '.'
            }
        })
        .collect()
}

/// A clip's notes grouped by the beat they start on: "0: C3 E3 G3 (4)".
fn note_lines(c: &Value) -> Vec<String> {
    let ns = c["notes"].as_array().map_or(&[][..], Vec::as_slice);
    let mut lines: Vec<(f64, Vec<String>)> = Vec::new();
    for n in ns {
        let beat = r(n["beat"].as_f64().unwrap_or(0.0));
        let label = format!(
            "{}({})",
            notes::name(n["key"].as_u64().unwrap_or(0).min(127) as u8),
            r(n["len"].as_f64().unwrap_or(0.0))
        );
        match lines.last_mut() {
            Some((b, v)) if *b == beat => v.push(label),
            _ => lines.push((beat, vec![label])),
        }
    }
    lines
        .into_iter()
        .map(|(b, v)| format!("beat {b}: {}", v.join(" ")))
        .collect()
}

/// Most notes listed per clip before it is summarised instead.
const LISTED: usize = 64;
/// Bars drawn in a lane.
const LANE_BARS: usize = 96;

/// The human-readable arrangement `describe_arrangement` returns.
pub fn describe(state: &Value) -> String {
    let t = &state["transport"];
    let per = bar_beats(state);
    let end = song_end(state);
    let bars = (end / per).ceil() as usize;
    let mut s = String::new();
    let folder = state["folder"].as_str().unwrap_or("");
    let name = Path::new(folder)
        .file_name()
        .map_or(folder.into(), |n| n.to_string_lossy().into_owned());
    let _ = writeln!(
        s,
        "Project \"{name}\" ({folder}){}",
        if state["dirty"].as_bool() == Some(true) {
            ", unsaved changes"
        } else {
            ""
        }
    );
    let _ = writeln!(
        s,
        "{} BPM, {}/{}, {} bar{} long (to beat {}); main {} dB",
        tempo(state),
        t["num"],
        t["den"],
        bars,
        if bars == 1 { "" } else { "s" },
        r(end),
        state["main_db"]
    );
    if t["loop"].as_bool() == Some(true) {
        let a = t["loop_start"].as_f64().unwrap_or(0.0);
        let _ = writeln!(
            s,
            "Loop on: beats {} to {} ({} to {})",
            r(a),
            r(a + t["loop_len"].as_f64().unwrap_or(0.0)),
            bar_beat(state, a),
            bar_beat(state, a + t["loop_len"].as_f64().unwrap_or(0.0))
        );
    }
    let shown = bars.min(LANE_BARS);
    if shown > 0 {
        let _ = writeln!(
            s,
            "\nTimeline (one character per bar{}):",
            if bars > shown {
                format!(", first {shown} of {bars}")
            } else {
                String::new()
            }
        );
        for tr in tracks(state) {
            let _ = writeln!(
                s,
                "  {:<16} |{}|",
                tr["name"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(16)
                    .collect::<String>(),
                lane(state, tr, shown)
            );
        }
    }
    let _ = writeln!(s, "\nTracks:");
    if tracks(state).is_empty() {
        let _ = writeln!(s, "  (none)");
    }
    for tr in tracks(state) {
        let mut flags = Vec::new();
        if tr["mute"].as_bool() == Some(true) {
            flags.push("muted".to_string());
        }
        if tr["solo"].as_bool() == Some(true) {
            flags.push("solo".to_string());
        }
        if tr.get("frozen").is_some_and(|f| !f.is_null()) {
            flags.push("frozen".to_string());
        }
        let pan = tr["pan"].as_f64().unwrap_or(0.0);
        let pan = if pan.abs() < 0.005 {
            "C".to_string()
        } else {
            format!(
                "{}{}",
                (pan.abs() * 50.0).round(),
                if pan < 0.0 { "L" } else { "R" }
            )
        };
        let _ = writeln!(
            s,
            "- [{}] {} ({}) — {} dB, pan {pan}{}",
            tr["id"],
            tr["name"].as_str().unwrap_or(""),
            tr["kind"].as_str().unwrap_or(""),
            r(tr["volume_db"].as_f64().unwrap_or(0.0)),
            if flags.is_empty() {
                String::new()
            } else {
                format!(", {}", flags.join(", "))
            }
        );
        let plugins: Vec<String> = tr["inserts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| {
                format!(
                    "{} [{}]{}",
                    i["name"].as_str().unwrap_or(""),
                    i["uid"],
                    if i["bypass"].as_bool() == Some(true) {
                        " (bypassed)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        if !plugins.is_empty() {
            let _ = writeln!(s, "    plugins: {}", plugins.join(" → "));
        }
        let sends: Vec<String> = tr["sends"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, db)| format!("{} {} dB", track_name(state, id.parse().unwrap_or(0)), db))
            .collect();
        if !sends.is_empty() {
            let _ = writeln!(s, "    sends: {}", sends.join(", "));
        }
        for e in tr["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["points"].as_array().is_some_and(|p| !p.is_empty()))
        {
            let _ = writeln!(
                s,
                "    automation: {} ({} points)",
                e["param"],
                e["points"].as_array().map_or(0, Vec::len)
            );
        }
        for c in tr["clips"].as_array().into_iter().flatten() {
            let (a, b) = clip_span(state, c);
            let file = c["file"].as_str().unwrap_or("");
            let what = if file.is_empty() {
                format!("{} notes", c["notes"].as_array().map_or(0, Vec::len))
            } else {
                format!("audio {file}")
            };
            let _ = writeln!(
                s,
                "    clip [{}] \"{}\": beats {}–{} (bar {} to {}), {what}",
                c["id"],
                c["name"].as_str().unwrap_or(""),
                r(a),
                r(b),
                bar_beat(state, a),
                bar_beat(state, b)
            );
            let lines = note_lines(c);
            if lines.len() <= LISTED {
                for l in lines {
                    let _ = writeln!(s, "      {l}");
                }
            } else {
                let _ = writeln!(
                    s,
                    "      ({} note onsets; call get_state with include_notes for all)",
                    lines.len()
                );
            }
        }
    }
    if let Some(e) = state["error"].as_str() {
        let _ = writeln!(s, "\nBloom says: {e}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Value {
        json!({
            "folder": "/tmp/Song", "dirty": true, "busy": "", "position": 0.0, "main_db": 0.0,
            "transport": { "tempo": 120.0, "num": 4, "den": 4, "loop": false, "loop_start": 0.0, "loop_len": 16.0, "start": 0.0 },
            "tracks": [{ "id": 3, "name": "Keys", "kind": "midi", "volume_db": -3.0, "pan": -0.5, "mute": false, "solo": false, "sends": { "1": -12.0 },
                "inserts": [{ "uid": 5, "name": "DLSMusicDevice", "bypass": false }], "automation": [],
                "clips": [{ "id": 9, "name": "Keys 1", "file": "", "start": 4.0, "length": 8.0,
                    "notes": [{ "beat": 0.0, "len": 4.0, "key": 60, "velocity": 0.8 }, { "beat": 0.0, "len": 4.0, "key": 64, "velocity": 0.8 }] }] },
                { "id": 1, "name": "A Return", "kind": "return", "volume_db": 0.0, "pan": 0.0, "clips": [], "inserts": [] }],
        })
    }

    #[test]
    fn summary_speaks_beats_and_ids() {
        let s = summary(&state(), true, None);
        let c = &s["tracks"][0]["clips"][0];
        assert_eq!(
            (
                c["start_beat"].as_f64(),
                c["end_beat"].as_f64(),
                c["position"].as_str()
            ),
            (Some(4.0), Some(12.0), Some("2.1"))
        );
        assert_eq!(c["notes"][1]["note"], "E3");
        assert_eq!(s["tracks"][0]["sends"][0]["return_name"], "A Return");
        assert_eq!(s["song_end_beat"], 12.0);
        assert_eq!(s["project"]["scratch"], false);
        assert!(
            summary(&state(), false, Some(Path::new("/tmp/Song")))["project"]["note"].is_string()
        );
    }

    #[test]
    fn description_reads_like_an_arrangement() {
        let d = describe(&state());
        assert!(d.contains("120 BPM, 4/4, 3 bars long"), "{d}");
        assert!(d.contains("|.##|"), "{d}");
        assert!(d.contains("beat 0: C3(4) E3(4)"), "{d}");
        assert!(d.contains("pan 25L"), "{d}");
        assert!(d.contains("sends: A Return -12.0 dB"), "{d}");
    }
}
