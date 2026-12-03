//! Track routing and recording: the audio interface's ports, which input
//! a track records and monitors and which output it plays to, arming
//! tracks and starting a recording.

use serde_json::{json, Value};

use super::args::{flag, text, track, track_id, tracks};
use super::schema::{self, boolean, choice, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "get_routing",
            "Get routing",
            "The audio interface's input and output ports (by name, with their channels), the channels Main plays on, and each track's input (what it records and monitors; null = the first input), output (null = Main), monitoring (in, auto, off) and record arm.",
            object(&[], &[]),
            get_routing,
        )
        .read_only(),
        Tool::new(
            "set_routing",
            "Set track routing",
            "Route a track: input is the input port it records and monitors (a port name from get_routing); output is the output port it plays to, or \"main\" for the main mix; monitor is in (always hear the input), auto (hear it while armed and recording) or off. Return tracks have no input.",
            object(
                &[
                    ("track", schema::track("The track.")),
                    ("input", string("An input port name (from get_routing).")),
                    ("output", string("An output port name, or \"main\".")),
                    ("monitor", choice("Input monitoring.", &["in", "auto", "off"])),
                ],
                &["track"],
            ),
            set_routing,
        ),
        Tool::new(
            "arm_track",
            "Arm track",
            "Record-arm an audio or MIDI track (the next recording lands on it) or disarm it.",
            object(&[("track", schema::track("The audio or MIDI track.")), ("armed", boolean("true to arm, false to disarm."))], &["track", "armed"]),
            arm_track,
        ),
        Tool::new(
            "record",
            "Record",
            "Start recording on every armed track from the start marker (see locate): audio tracks record their input, MIDI tracks the notes played on a connected controller. Call stop to finish the take. Needs an armed track, and an audio device for audio tracks.",
            object(&[], &[]),
            record,
        ),
    ]
}

fn ports(state: &Value, side: &str) -> Vec<String> {
    state["io"][side]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["name"].as_str().map(str::to_string))
        .collect()
}

/// The port of `side` (inputs or outputs) `want` names (case-insensitive).
pub fn port(state: &Value, side: &str, want: &str) -> Result<String, String> {
    let all = ports(state, side);
    all.iter()
        .find(|p| p.eq_ignore_ascii_case(want.trim()))
        .cloned()
        .ok_or_else(|| {
            let kind = if side == "inputs" { "input" } else { "output" };
            if all.is_empty() {
                format!("no {kind} port \"{want}\": the audio device has no {side}")
            } else {
                format!("no {kind} port \"{want}\" ({side}: {})", all.join(", "))
            }
        })
}

fn get_routing(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let list: Vec<Value> = tracks(&state)
        .iter()
        .map(|t| json!({ "id": t["id"], "name": t["name"], "kind": t["kind"], "input": t["input"], "output": t["output"], "monitor": t["monitor"], "armed": t["arm"] }))
        .collect();
    Ok(
        json!({ "inputs": state["io"]["inputs"], "outputs": state["io"]["outputs"], "main_channels": state["io"]["main"], "tracks": list }),
    )
}

fn set_routing(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    let t = track(&state, &json!(id))?;
    let mut q = vec![("track", id.to_string())];
    if let Some(i) = text(a, "input")? {
        if t["kind"] == "return" {
            return Err(format!(
                "track {id} is a return track: it is fed by sends, not an input"
            ));
        }
        q.push(("input", port(&state, "inputs", &i)?));
    }
    if let Some(o) = text(a, "output")? {
        q.push((
            "output",
            if o.trim().eq_ignore_ascii_case("main") {
                String::new()
            } else {
                port(&state, "outputs", &o)?
            },
        ));
    }
    if let Some(m) = text(a, "monitor")? {
        if !["in", "auto", "off"].contains(&m.as_str()) {
            return Err(format!("monitor is in, auto or off, not `{m}`"));
        }
        q.push(("monitor", m));
    }
    if q.len() == 1 {
        return Err("give input, output and/or monitor".into());
    }
    let after = b.post("/api/mixer", &q)?;
    let t = track(&after, &json!(id))?;
    Ok(
        json!({ "track": id, "input": t["input"], "output": if t["output"].is_null() { json!("main") } else { t["output"].clone() }, "monitor": t["monitor"] }),
    )
}

fn arm_track(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    let want = flag(a, "armed")?.ok_or("armed is required")?;
    let t = track(&state, &json!(id))?;
    if t["kind"] == "return" {
        return Err(format!(
            "track {id} is a return track: only audio and MIDI tracks record"
        ));
    }
    if t["arm"].as_bool() != Some(want) {
        b.post("/api/arm", &[("track", id.to_string())])?;
    }
    Ok(json!({ "track": id, "armed": want }))
}

fn record(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    let after = b.post("/api/record", &[])?;
    let armed: Vec<Value> = tracks(&after)
        .iter()
        .filter(|t| t["arm"] == true)
        .map(|t| t["id"].clone())
        .collect();
    Ok(
        json!({ "transport": after["busy"], "recording_tracks": armed, "from_beat": after["transport"]["start"] }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_resolve_by_name_and_say_what_exists() {
        let s = json!({ "io": { "inputs": [{ "name": "In 1", "channels": [0] }, { "name": "In 1 + 2", "channels": [0, 1] }], "outputs": [] } });
        assert_eq!(port(&s, "inputs", "in 1 + 2").unwrap(), "In 1 + 2");
        assert!(port(&s, "inputs", "In 3")
            .unwrap_err()
            .contains("In 1, In 1 + 2"));
        assert!(port(&s, "outputs", "Out 3")
            .unwrap_err()
            .contains("has no outputs"));
    }
}
