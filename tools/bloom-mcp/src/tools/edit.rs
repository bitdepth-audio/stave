//! Shaping clips: trimming either edge, fades on audio clips, and
//! crossfading an audio clip into the one that follows it.

use serde_json::{json, Value};

use super::args::{clip, clip_span, need_id, num, tempo};
use super::schema::{self, beat, object};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "trim_clip",
            "Trim clip",
            "Move a clip's start and/or end edge (song beats) without moving what it plays: trimming the start in skips into the clip's audio or notes, pulling it out reveals more (back to the source's start). An audio clip cannot reach past the end of its file. Returns the clip's new span.",
            object(&[("clip", schema::clip()), ("start_beat", beat("The new start edge (default: where it is).")), ("end_beat", beat("The new end edge (default: where it is)."))], &["clip"]),
            trim_clip,
        ),
        Tool::new(
            "set_fades",
            "Set clip fades",
            "Set an audio clip's fade-in and fade-out lengths in seconds (linear; 0 removes one). Together they are at most the clip's length. MIDI clips have no fades.",
            object(&[("clip", schema::clip()), ("fade_in_seconds", json!({ "type": "number", "minimum": 0, "description": "Fade-in length, seconds (default: unchanged)." })), ("fade_out_seconds", json!({ "type": "number", "minimum": 0, "description": "Fade-out length, seconds (default: unchanged)." }))], &["clip"]),
            set_fades,
        ),
        Tool::new(
            "crossfade_clips",
            "Crossfade clips",
            "Crossfade an audio clip into the clip that starts where it ends on the same track: both reach across the cut and fade over a short overlap (about 20 ms, less where a clip has no audio to spare), so the join is seamless. Give the earlier clip.",
            object(&[("clip", schema::clip())], &["clip"]),
            crossfade_clips,
        ),
    ]
}

fn r(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn is_midi(c: &Value) -> bool {
    c["file"].as_str().unwrap_or("").is_empty()
}

/// The `/api/clip op=trim` query for trimming `c` to `[start, end)` beats
/// at `tempo`: its offset and length in the clip's own unit (beats for a
/// MIDI clip, seconds for audio).
pub fn trim_query(
    c: &Value,
    start: f64,
    end: f64,
    tempo: f64,
) -> Result<[(&'static str, String); 3], String> {
    let (at, offset) = (
        c["start"].as_f64().unwrap_or(0.0),
        c["offset"].as_f64().unwrap_or(0.0),
    );
    let per_unit = if is_midi(c) { 1.0 } else { tempo / 60.0 };
    let source_start = at - offset * per_unit;
    if start < source_start.max(0.0) - 1e-9 {
        return Err(format!(
            "start_beat {start} is before the clip's source begins (beat {})",
            r(source_start.max(0.0))
        ));
    }
    if end <= start {
        return Err(format!("end_beat {end} must be after start_beat {start}"));
    }
    let new_offset = (start - source_start) / per_unit;
    Ok([
        ("start", start.to_string()),
        ("offset", new_offset.to_string()),
        ("length", ((end - start) / per_unit).to_string()),
    ])
}

fn trim_clip(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    let (_, c) = clip(&state, id)?;
    let (s, e) = clip_span(&state, c);
    let (start, end) = (
        num(a, "start_beat")?.unwrap_or(s),
        num(a, "end_beat")?.unwrap_or(e),
    );
    let mut q = vec![("clip", id.to_string()), ("op", "trim".to_string())];
    q.extend(trim_query(c, start, end, tempo(&state))?);
    let after = b.post("/api/clip", &q)?;
    let (_, c) = clip(&after, id)
        .map_err(|_| format!("Bloom did not trim clip {id} (is the track frozen?)"))?;
    let (s, e) = clip_span(&after, c);
    let mut out = json!({ "clip": id, "start_beat": r(s), "end_beat": r(e) });
    if (e - end).abs() > 1e-3 || (s - start).abs() > 1e-3 {
        out["note"] =
            json!("Bloom kept the clip within its source: it could not reach the asked-for edges.");
    }
    Ok(out)
}

fn set_fades(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    let (_, c) = clip(&state, id)?;
    if is_midi(c) {
        return Err(format!(
            "clip {id} is a MIDI clip: only audio clips have fades"
        ));
    }
    let fin = num(a, "fade_in_seconds")?.unwrap_or(c["fade_in"].as_f64().unwrap_or(0.0));
    let fout = num(a, "fade_out_seconds")?.unwrap_or(c["fade_out"].as_f64().unwrap_or(0.0));
    if fin < 0.0 || fout < 0.0 {
        return Err("fades are 0 seconds or more".into());
    }
    let after = b.post(
        "/api/clip",
        &[
            ("clip", id.to_string()),
            ("op", "fade".into()),
            ("in", fin.to_string()),
            ("out", fout.to_string()),
        ],
    )?;
    let (_, c) = clip(&after, id)?;
    Ok(
        json!({ "clip": id, "fade_in_seconds": r(c["fade_in"].as_f64().unwrap_or(0.0)), "fade_out_seconds": r(c["fade_out"].as_f64().unwrap_or(0.0)), "length_seconds": r(c["length"].as_f64().unwrap_or(0.0)) }),
    )
}

fn crossfade_clips(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let id = need_id(a, "clip")?;
    let state = b.state()?;
    let (_, c) = clip(&state, id)?;
    if is_midi(c) {
        return Err(format!(
            "clip {id} is a MIDI clip: only audio clips crossfade"
        ));
    }
    let after = b.post(
        "/api/clip",
        &[("clip", id.to_string()), ("op", "crossfade".into())],
    )?;
    let (_, c) = clip(&after, id)?;
    Ok(json!({ "clip": id, "fade_out_seconds": r(c["fade_out"].as_f64().unwrap_or(0.0)) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_speak_the_clips_own_unit() {
        // A MIDI clip at beat 4 skipping 1 beat of its notes, 4 beats long.
        let midi = json!({ "start": 4.0, "offset": 1.0, "length": 4.0, "file": "" });
        let q = trim_query(&midi, 3.0, 6.0, 120.0).unwrap();
        assert_eq!(q.map(|(_, v)| v), ["3".to_string(), "0".into(), "3".into()]);
        assert!(trim_query(&midi, 2.5, 6.0, 120.0)
            .unwrap_err()
            .contains("before the clip's source"));
        assert!(trim_query(&midi, 6.0, 5.0, 120.0).is_err());
        // An audio clip at 120 BPM: a beat is half a second.
        let audio = json!({ "start": 4.0, "offset": 0.5, "length": 2.0, "file": "a.wav" });
        let q = trim_query(&audio, 4.0, 6.0, 120.0).unwrap();
        assert_eq!(
            q.map(|(_, v)| v),
            ["4".to_string(), "0.5".into(), "1".into()]
        );
        let q = trim_query(&audio, 3.0, 8.0, 120.0).unwrap();
        assert_eq!(
            q.map(|(_, v)| v),
            ["3".to_string(), "0".into(), "2.5".into()]
        );
    }
}
