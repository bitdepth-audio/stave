//! Tracks and the mixer: adding and deleting tracks, faders, pan, mute,
//! solo, sends, and automation.

use serde_json::{json, Value};

use super::args::{flag, id, insert, need_text, num, text, track, track_id};
use super::schema::{self, boolean, choice, integer, number_in, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "add_track",
            "Add track",
            "Add a track and return its id. kind: midi (notes played by an instrument plugin: add one with add_plugin), audio (audio clips: import_audio), or return (an aux bus the other tracks send to with set_mixer sends; put reverbs and delays here).",
            object(&[("kind", choice("Track kind.", &["midi", "audio", "return"])), ("name", string("Track name (default: \"MIDI 2\", \"Audio 1\", …)."))], &["kind"]),
            add_track,
        ),
        Tool::new(
            "add_track_preset",
            "Add track preset",
            "Add a track preset: a new MIDI track with a Bitdepth plugin chain on it, each plugin on a factory preset, as one undo step. \"Guitar Rig\" is Alnico (the modelled guitar, BRIDGE HUMBUCKER) into Anvil (CLASSIC) into Tolex (PLEXI SHRED); \"Bass Rig\" is Alnico (BASS 4 FINGER) into Tolex (INIT). Play it with add_midi_clip or a controller. A plugin that is not installed refuses it, adding nothing. Returns the track's id, name and plugins (uids, in order).",
            object(&[("name", choice("The track preset.", &["Guitar Rig", "Bass Rig"]))], &["name"]),
            add_track_preset,
        ),
        Tool::new(
            "group_tracks",
            "Group tracks",
            "Put tracks into a new group track (as Ableton's Cmd+G): a bus they sum into, with its own fader, plugins, sends, mute and solo, placed at the first of them and named \"Group\" (rename it with rename_track). Grouping a group nests it. Return tracks cannot be grouped. One undo step. Returns the group's id.",
            object(&[("tracks", json!({ "type": "array", "minItems": 1, "items": schema::track("A track to group"), "description": "The tracks to group, each a track id or its exact name." }))], &["tracks"]),
            group_tracks,
        ),
        Tool::new(
            "ungroup_tracks",
            "Ungroup tracks",
            "Dissolve group tracks (as Ableton's Cmd+Shift+G): the tracks in each move up a level, those left in no group play to the output they had before they were grouped, and the group track (with its plugins) goes. One undo step. Returns the freed tracks.",
            object(&[("groups", json!({ "type": "array", "minItems": 1, "items": schema::track("A group track"), "description": "The group tracks to dissolve, each a track id or its exact name." }))], &["groups"]),
            ungroup_tracks,
        ),
        Tool::new("delete_track", "Delete track", "Delete a track with its clips, plugins and automation (a group track goes with every track in it; undoable with undo).", object(&[("track", schema::track("The track to delete."))], &["track"]), delete_track).destructive(),
        Tool::new(
            "set_mixer",
            "Set mixer",
            "Set a track's fader (volume_db, -60 = silent … +6), pan (-1 left … 1 right), mute, solo and send levels to return tracks; only the fields given change. track \"main\" sets the main output fader (volume_db only).",
            object(
                &[
                    ("track", schema::track("The track, or \"main\" for the main output.")),
                    ("volume_db", json!({ "type": "number", "maximum": 6, "description": "Fader level in dB: 0 is unity, +6 the top; -60 and below is silence." })),
                    ("pan", number_in("Pan: -1 hard left, 0 centre, 1 hard right.", -1.0, 1.0)),
                    ("mute", boolean("Mute the track.")),
                    ("solo", boolean("Solo the track.")),
                    (
                        "sends",
                        json!({
                            "type": "array",
                            "description": "Send levels into return tracks: each {return, db}; db -60 or below (or null) turns the send off.",
                            "items": { "type": "object", "properties": {
                                "return": { "type": ["integer", "string"], "description": "The return track (id or name)." },
                                "db": { "type": ["number", "null"], "minimum": -70, "maximum": 0, "description": "Send level in dB (0 = unity, the top)." }
                            }, "required": ["return"], "additionalProperties": false }
                        }),
                    ),
                ],
                &["track"],
            ),
            set_mixer,
        ),
        Tool::new(
            "automate",
            "Automate parameter",
            "Draw an automation envelope over the song: a parameter's value at each point (beats from the song start), with straight (curve 0) or bent segments between points. Replaces the parameter's existing envelope; an empty points list clears it. param volume takes dB (-70…6), pan -1…1, send dB (with return), plugin 0…1 of the plugin's parameter (with plugin uid and plugin_param, the parameter's name or index from get_plugin).",
            object(
                &[
                    ("track", schema::track("The track (optional for param plugin: the plugin's track).")),
                    ("param", choice("What to automate.", &["volume", "pan", "send", "plugin"])),
                    ("return", json!({ "type": ["integer", "string"], "description": "For param send: the return track (id or name)." })),
                    ("plugin", integer("For param plugin: the plugin's uid (from get_state).")),
                    ("plugin_param", json!({ "type": ["string", "integer"], "description": "For param plugin: the parameter's name (exact, or a unique part, case-insensitive) or 0-based index, from get_plugin." })),
                    (
                        "points",
                        json!({ "type": "array", "description": "Breakpoints, in any order.", "items": { "type": "object", "properties": {
                            "beat": { "type": "number", "minimum": 0, "description": "Beats from the song start." },
                            "value": { "type": "number", "description": "In the param's units: dB for volume and send, -1…1 for pan, 0…1 for plugin." },
                            "curve": { "type": "number", "minimum": -1, "maximum": 1, "description": "Bend of the segment to the next point: 0 straight, -1…1 curved." }
                        }, "required": ["beat", "value"], "additionalProperties": false } }),
                    ),
                ],
                &["param", "points"],
            ),
            automate,
        ),
    ]
}

fn add_track(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let kind = need_text(a, "kind")?;
    if !["midi", "audio", "return"].contains(&kind.as_str()) {
        return Err(format!("kind must be midi, audio or return, not `{kind}`"));
    }
    let state = b.post("/api/track", &[("kind", kind.clone())])?;
    let id = state["selected"]
        .as_u64()
        .ok_or("Bloom did not say which track it added")?;
    let mut name = track(&state, &json!(id))?["name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if let Some(n) = text(a, "name")?.filter(|n| !n.trim().is_empty()) {
        b.post(
            "/api/rename",
            &[("track", id.to_string()), ("name", n.clone())],
        )?;
        name = n;
    }
    Ok(json!({ "track": id, "name": name, "kind": kind }))
}

fn add_track_preset(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let name = need_text(a, "name")?;
    let state = b.post("/api/track-preset", &[("name", name)])?;
    let id = state["selected"]
        .as_u64()
        .ok_or("Bloom did not say which track it added")?;
    let t = track(&state, &json!(id))?;
    let plugins: Vec<Value> = t["inserts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| json!({ "uid": i["uid"], "name": i["name"] }))
        .collect();
    Ok(json!({ "track": id, "name": t["name"], "plugins": plugins }))
}

/// The ids of the track list argument `key`.
fn track_ids(state: &Value, a: &Value, key: &str) -> Result<Vec<String>, String> {
    let list = a[key]
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or_else(|| format!("{key} is required: a list of track ids or names"))?;
    list.iter()
        .map(|r| Ok(track(state, r)?["id"].as_u64().unwrap_or(0).to_string()))
        .collect()
}

fn group_tracks(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let ids = track_ids(&state, a, "tracks")?;
    let made = b.post("/api/group", &[("track", ids.join(","))])?;
    Ok(
        json!({ "group": made["group"], "tracks": ids.iter().filter_map(|i| i.parse::<u64>().ok()).collect::<Vec<_>>() }),
    )
}

fn ungroup_tracks(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let ids = track_ids(&state, a, "groups")?;
    for id in &ids {
        let t = track(&state, &json!(id.parse::<u64>().unwrap_or(0)))?;
        if t["kind"] != "group" {
            return Err(format!(
                "track {} \"{}\" is not a group track",
                t["id"],
                t["name"].as_str().unwrap_or("")
            ));
        }
    }
    let freed = b.post("/api/ungroup", &[("track", ids.join(","))])?;
    Ok(
        json!({ "ungrouped": ids.iter().filter_map(|i| i.parse::<u64>().ok()).collect::<Vec<_>>(), "tracks": freed["tracks"] }),
    )
}

fn delete_track(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    b.post("/api/delete", &[("track", id.to_string())])?;
    Ok(json!({ "deleted": id }))
}

/// The return track `r` names.
fn return_id(state: &Value, r: &Value) -> Result<u32, String> {
    let t = track(state, r)?;
    if t["kind"] != "return" {
        return Err(format!("track {} \"{}\" is not a return track (sends go to return tracks: add one with add_track kind return)", t["id"], t["name"].as_str().unwrap_or("")));
    }
    Ok(t["id"].as_u64().unwrap_or(0) as u32)
}

fn set_mixer(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let volume = num(a, "volume_db")?;
    let pan = num(a, "pan")?;
    if let Some(v) = volume.filter(|v| *v > 6.0) {
        return Err(format!("volume_db goes up to +6, not {v}"));
    }
    // Below the fader's bottom is silence, as at its bottom.
    let volume = volume.map(|v| v.max(-70.0));
    if let Some(p) = pan.filter(|p| !(-1.0..=1.0).contains(p)) {
        return Err(format!("pan must be -1…1, not {p}"));
    }
    if a["track"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("main"))
    {
        if pan.is_some()
            || a.get("mute").is_some()
            || a.get("solo").is_some()
            || a.get("sends").is_some()
        {
            return Err("the main output takes only volume_db".into());
        }
        let v = volume.ok_or("give volume_db for the main output")?;
        let state = b.post(
            "/api/mixer",
            &[("track", "main".into()), ("volume", v.to_string())],
        )?;
        return Ok(json!({ "main_volume_db": state["main_db"] }));
    }
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    let sends: Vec<(u32, f64)> = match a.get("sends") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|s| {
                let r = return_id(&state, s.get("return").ok_or("each send needs return")?)?;
                if r == id {
                    return Err("a return track cannot send to itself".to_string());
                }
                let db = s.get("db").and_then(Value::as_f64).unwrap_or(-70.0);
                if !(-70.0..=6.0).contains(&db) {
                    return Err(format!("send db must be -70…6, not {db}"));
                }
                Ok((r, db))
            })
            .collect::<Result<_, String>>()?,
        Some(_) => return Err("sends must be an array of {return, db}".into()),
    };
    let solo = flag(a, "solo")?;
    let mut q = vec![("track", id.to_string())];
    if let Some(v) = volume {
        q.push(("volume", v.to_string()));
    }
    if let Some(p) = pan {
        q.push(("pan", p.to_string()));
    }
    if let Some(s) = solo {
        q.push(("solo", if s { "on" } else { "off" }.into()));
    }
    let mut state = if q.len() > 1 {
        b.post("/api/mixer", &q)?
    } else {
        state
    };
    for (r, db) in sends {
        state = b.post(
            "/api/mixer",
            &[("track", id.to_string()), ("send", format!("{r}:{db}"))],
        )?;
    }
    if let Some(m) = flag(a, "mute")? {
        if track(&state, &json!(id))?["mute"].as_bool() != Some(m) {
            state = b.post("/api/mute", &[("track", id.to_string())])?;
        }
    }
    let t = track(&state, &json!(id))?;
    // Bloom keeps these as f32: round away the float noise.
    let r = |v: &Value| {
        v.as_f64()
            .map_or(Value::Null, |x| json!((x * 1000.0).round() / 1000.0))
    };
    Ok(
        json!({ "track": id, "volume_db": r(&t["volume_db"]), "pan": r(&t["pan"]), "mute": t["mute"], "solo": t["solo"], "sends": t["sends"] }),
    )
}

/// Bloom's fader law: dB → 0…1 (−60…+6 dB linear, −70 silent).
pub fn volume_norm(db: f64) -> f64 {
    if db <= -70.0 {
        0.0
    } else {
        ((db + 60.0) / 66.0).clamp(0.0, 1.0)
    }
}

/// Bloom's send law: dB → knob 0…1 (gain = knob²).
pub fn send_norm(db: f64) -> f64 {
    if db <= -70.0 {
        0.0
    } else {
        10f64.powf(db / 40.0).min(1.0)
    }
}

fn automate(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let kind = need_text(a, "param")?;
    let given_track = a.get("track").filter(|v| !v.is_null());
    let (track_id, param, to_norm): (u32, String, fn(f64) -> f64) = match kind.as_str() {
        "volume" => (track_id(&state, a, "track")?, "volume".into(), volume_norm),
        "pan" => (track_id(&state, a, "track")?, "pan".into(), |p| {
            ((p + 1.0) / 2.0).clamp(0.0, 1.0)
        }),
        "send" => {
            let r = return_id(
                &state,
                a.get("return")
                    .filter(|v| !v.is_null())
                    .ok_or("param send needs return (the return track)")?,
            )?;
            (
                track_id(&state, a, "track")?,
                format!("send:{r}"),
                send_norm,
            )
        }
        "plugin" => {
            let uid = id(a, "plugin")?.ok_or("param plugin needs plugin (the plugin's uid)")?;
            let want = a
                .get("plugin_param")
                .filter(|v| !v.is_null())
                .ok_or("param plugin needs plugin_param (the parameter's name or index)")?;
            let (t, _) = insert(&state, uid)?;
            let index = super::params::param_index(&super::params::read(b, uid)?, want)?;
            let tid = t["id"].as_u64().unwrap_or(0) as u32;
            if given_track.is_some() && track_id(&state, a, "track")? != tid {
                return Err(format!(
                    "plugin {uid} is on track {tid}, not the track given"
                ));
            }
            (tid, format!("plugin:{uid}:{index}"), |v| v.clamp(0.0, 1.0))
        }
        other => {
            return Err(format!(
                "param must be volume, pan, send or plugin, not `{other}`"
            ))
        }
    };
    let points = a
        .get("points")
        .and_then(Value::as_array)
        .ok_or("points must be an array of {beat, value, curve}")?;
    let mut wire = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let beat = num(p, "beat")?
            .filter(|b| *b >= 0.0)
            .ok_or_else(|| format!("points[{i}] needs beat ≥ 0"))?;
        let value = num(p, "value")?.ok_or_else(|| format!("points[{i}] needs value"))?;
        let curve = num(p, "curve")?.unwrap_or(0.0).clamp(-1.0, 1.0);
        wire.push(format!("{beat}:{:.5}:{curve}", to_norm(value)));
    }
    b.post(
        "/api/automation",
        &[
            ("track", track_id.to_string()),
            ("param", param.clone()),
            ("points", wire.join(",")),
        ],
    )?;
    Ok(json!({ "track": track_id, "param": param, "points": wire.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laws_match_blooms() {
        assert_eq!(volume_norm(-70.0), 0.0);
        assert!((volume_norm(0.0) - 60.0 / 66.0).abs() < 1e-9);
        assert_eq!(volume_norm(6.0), 1.0);
        assert_eq!(send_norm(0.0), 1.0);
        assert!((send_norm(-12.0) - 10f64.powf(-0.3)).abs() < 1e-9);
    }
}
