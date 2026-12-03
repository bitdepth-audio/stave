//! Musical time and the transport: tempo, meter, loop, play, stop and
//! the start marker.

use serde_json::{json, Value};

use super::args::{flag, need_num, num};
use super::schema::{beat, boolean, number_in, object};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "set_tempo",
            "Set tempo",
            "Set the song tempo in BPM (quarter notes per minute, 20-999). MIDI clips and their notes stay on their beats when the tempo changes; audio clips keep their length in seconds (so they span more or fewer beats).",
            object(&[("bpm", number_in("Tempo, BPM.", 20.0, 999.0))], &["bpm"]),
            set_tempo,
        ),
        Tool::new(
            "set_time_signature",
            "Set time signature",
            "Set the meter, e.g. 4/4, 3/4, 6/8. Beats in every tool stay quarter notes; a bar is numerator × 4 / denominator of them (6/8: 3 beats per bar).",
            object(&[("numerator", json!({ "type": "integer", "minimum": 1, "maximum": 32, "description": "Beats per bar (the top number)." })), ("denominator", json!({ "type": "integer", "enum": [1, 2, 4, 8, 16, 32], "description": "The note value of a beat (the bottom number)." }))], &["numerator", "denominator"]),
            set_time_signature,
        ),
        Tool::new(
            "set_loop",
            "Set loop",
            "Turn the loop on or off and/or set its region; render range \"loop\" renders exactly this region.",
            object(&[("enabled", boolean("Loop playback on or off.")), ("start_beat", beat("Where the loop starts.")), ("length_beats", json!({ "type": "number", "exclusiveMinimum": 0, "description": "The loop's length in beats (4/4: 4 per bar)." }))], &[]),
            set_loop,
        ),
        Tool::new(
            "play",
            "Play",
            "Start playback from the start marker (or from from_beat). A headless Bloom started by this server has no audio output, so this only moves the playhead; render is how to hear the result as a file. Attached to the Bloom app, this plays out loud.",
            object(&[("from_beat", beat("Move the start marker here first."))], &[]),
            play,
        ),
        Tool::new("stop", "Stop", "Stop playback (or recording) and return to the start marker.", object(&[], &[]), stop),
        Tool::new("locate", "Locate", "Move the start marker (where play starts) to a beat; while playing, jump there.", object(&[("beat", beat("The beat to move to."))], &["beat"]), locate),
    ]
}

fn transport(state: &Value) -> Value {
    let t = &state["transport"];
    json!({ "tempo": t["tempo"], "time_signature": format!("{}/{}", t["num"], t["den"]), "loop": { "on": t["loop"], "start_beat": t["loop_start"], "length_beats": t["loop_len"] }, "start_marker_beat": t["start"], "transport": if state["busy"].as_str().unwrap_or("").is_empty() { "stopped" } else { state["busy"].as_str().unwrap_or("") } })
}

fn set_tempo(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let bpm = need_num(a, "bpm")?;
    Ok(transport(
        &b.post("/api/transport", &[("bpm", bpm.to_string())])?,
    ))
}

fn set_time_signature(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let n = need_num(a, "numerator")?;
    let d = need_num(a, "denominator")?;
    if n.fract() != 0.0 || d.fract() != 0.0 {
        return Err("numerator and denominator are whole numbers".into());
    }
    Ok(transport(&b.post(
        "/api/transport",
        &[("num", n.to_string()), ("den", d.to_string())],
    )?))
}

fn set_loop(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = Vec::new();
    if let Some(on) = flag(a, "enabled")? {
        q.push(("loop", if on { "on" } else { "off" }.to_string()));
    }
    if let Some(s) = num(a, "start_beat")? {
        q.push(("loop_start", s.to_string()));
    }
    if let Some(l) = num(a, "length_beats")? {
        q.push(("loop_len", l.to_string()));
    }
    if q.is_empty() {
        return Err("give enabled, start_beat and/or length_beats".into());
    }
    Ok(transport(&b.post("/api/transport", &q)?))
}

fn play(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    if let Some(at) = num(a, "from_beat")? {
        b.post("/api/start", &[("beat", at.max(0.0).to_string())])?;
    }
    Ok(transport(&b.post("/api/play", &[])?))
}

fn stop(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    Ok(transport(&b.post("/api/stop", &[])?))
}

fn locate(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let at = need_num(a, "beat")?;
    Ok(transport(&b.post(
        "/api/start",
        &[("beat", at.max(0.0).to_string())],
    )?))
}
