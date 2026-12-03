//! Reading tool arguments, and resolving what they name — a track by id
//! or name, a clip, a plugin insert — against Bloom's state, with errors
//! that say what exists instead.

use serde_json::Value;

/// A number argument.
pub fn num(args: &Value, key: &str) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|x| x.is_finite())
            .map(Some)
            .ok_or_else(|| format!("{key} must be a number, not {v}")),
    }
}

pub fn need_num(args: &Value, key: &str) -> Result<f64, String> {
    num(args, key)?.ok_or_else(|| format!("{key} is required"))
}

/// A whole-number id argument.
pub fn id(args: &Value, key: &str) -> Result<Option<u32>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} must be a whole-number id, not {v}")),
    }
}

pub fn need_id(args: &Value, key: &str) -> Result<u32, String> {
    id(args, key)?.ok_or_else(|| format!("{key} is required"))
}

pub fn text(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v) => Err(format!("{key} must be a string, not {v}")),
    }
}

pub fn need_text(args: &Value, key: &str) -> Result<String, String> {
    text(args, key)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

pub fn flag(args: &Value, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(v) => Err(format!("{key} must be true or false, not {v}")),
    }
}

/// The tracks in a state.
pub fn tracks(state: &Value) -> &[Value] {
    state["tracks"].as_array().map_or(&[], Vec::as_slice)
}

fn track_list(state: &Value) -> String {
    let all: Vec<String> = tracks(state)
        .iter()
        .map(|t| format!("{} \"{}\"", t["id"], t["name"].as_str().unwrap_or("")))
        .collect();
    if all.is_empty() {
        "there are no tracks".into()
    } else {
        format!("tracks: {}", all.join(", "))
    }
}

/// The track `r` names: its id, or its name (exact, then ignoring case).
pub fn track<'a>(state: &'a Value, r: &Value) -> Result<&'a Value, String> {
    let all = tracks(state);
    let found = match r {
        Value::Number(n) => all.iter().find(|t| t["id"].as_u64() == n.as_u64()),
        Value::String(s) => match s.trim().parse::<u64>() {
            Ok(n) => all.iter().find(|t| t["id"].as_u64() == Some(n)),
            Err(_) => all
                .iter()
                .find(|t| t["name"].as_str() == Some(s.as_str()))
                .or_else(|| {
                    all.iter().find(|t| {
                        t["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(s.trim()))
                    })
                }),
        },
        _ => return Err(format!("a track is named by its id or its name, not {r}")),
    };
    found.ok_or_else(|| format!("no track {r} ({})", track_list(state)))
}

/// The id of the track argument `key`.
pub fn track_id(state: &Value, args: &Value, key: &str) -> Result<u32, String> {
    let r = args
        .get(key)
        .filter(|v| !v.is_null())
        .ok_or_else(|| format!("{key} is required (a track id or name)"))?;
    Ok(track(state, r)?["id"].as_u64().unwrap_or(0) as u32)
}

/// Every clip: (track, clip).
pub fn clips(state: &Value) -> impl Iterator<Item = (&Value, &Value)> {
    tracks(state).iter().flat_map(|t| {
        t["clips"]
            .as_array()
            .into_iter()
            .flatten()
            .map(move |c| (t, c))
    })
}

/// The clip with id `id`, and its track.
pub fn clip(state: &Value, id: u32) -> Result<(&Value, &Value), String> {
    clips(state)
        .find(|(_, c)| c["id"].as_u64() == Some(u64::from(id)))
        .ok_or_else(|| {
            let ids: Vec<String> = clips(state).map(|(_, c)| c["id"].to_string()).collect();
            if ids.is_empty() {
                format!("no clip {id}: the project has no clips")
            } else {
                format!("no clip {id} (clips: {})", ids.join(", "))
            }
        })
}

/// Every clip id.
pub fn clip_ids(state: &Value) -> Vec<u64> {
    clips(state).filter_map(|(_, c)| c["id"].as_u64()).collect()
}

/// The clip ids in `after` that are not in `before`.
pub fn new_clips(before: &[u64], after: &Value) -> Vec<u64> {
    clip_ids(after)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect()
}

/// Every plugin insert uid.
pub fn insert_uids(state: &Value) -> Vec<u64> {
    tracks(state)
        .iter()
        .flat_map(|t| {
            t["inserts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i["uid"].as_u64())
        })
        .collect()
}

/// The insert with uid `uid`, and its track.
pub fn insert(state: &Value, uid: u32) -> Result<(&Value, &Value), String> {
    tracks(state)
        .iter()
        .find_map(|t| {
            t["inserts"]
                .as_array()?
                .iter()
                .find(|i| i["uid"].as_u64() == Some(u64::from(uid)))
                .map(|i| (t, i))
        })
        .ok_or_else(|| {
            let all: Vec<String> = tracks(state)
                .iter()
                .flat_map(|t| {
                    t["inserts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|i| format!("{} {}", i["uid"], i["name"].as_str().unwrap_or("")))
                })
                .collect();
            if all.is_empty() {
                format!("no plugin {uid}: no track has plugins")
            } else {
                format!("no plugin {uid} (plugins: {})", all.join(", "))
            }
        })
}

/// The tempo, BPM.
pub fn tempo(state: &Value) -> f64 {
    state["transport"]["tempo"]
        .as_f64()
        .filter(|t| *t > 0.0)
        .unwrap_or(120.0)
}

/// A clip's (start, end) in beats. A MIDI clip (no file) keeps its
/// length in beats; an audio clip in seconds.
pub fn clip_span(state: &Value, c: &Value) -> (f64, f64) {
    let start = c["start"].as_f64().unwrap_or(0.0);
    let length = c["length"].as_f64().unwrap_or(0.0);
    let midi = c["file"].as_str().unwrap_or("").is_empty();
    (
        start,
        start
            + if midi {
                length
            } else {
                length * tempo(state) / 60.0
            },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> Value {
        json!({ "transport": { "tempo": 90.0 }, "tracks": [
            { "id": 3, "name": "Keys", "kind": "midi", "clips": [{ "id": 9, "start": 4.0, "length": 2.0 }], "inserts": [{ "uid": 5, "name": "DLS" }] },
            { "id": 1, "name": "Return", "kind": "return", "clips": [], "inserts": [] },
        ] })
    }

    #[test]
    fn tracks_resolve_by_id_or_name() {
        let s = state();
        assert_eq!(track(&s, &json!(3)).unwrap()["name"], "Keys");
        assert_eq!(track(&s, &json!("keys")).unwrap()["id"], 3);
        assert_eq!(track(&s, &json!("3")).unwrap()["id"], 3);
        let e = track(&s, &json!("Bass")).unwrap_err();
        assert!(e.contains("3 \"Keys\""), "lists what exists: {e}");
    }

    #[test]
    fn clips_and_inserts_resolve_with_their_track() {
        let s = state();
        let (t, c) = clip(&s, 9).unwrap();
        assert_eq!(
            (t["id"].as_u64(), clip_span(&s, c)),
            (Some(3), (4.0, 6.0)),
            "a MIDI clip's length is beats"
        );
        let audio = json!({ "start": 4.0, "length": 2.0, "file": "Take 1.wav" });
        assert_eq!(
            clip_span(&s, &audio),
            (4.0, 7.0),
            "an audio clip's is seconds (at 90 BPM)"
        );
        assert!(clip(&s, 1).unwrap_err().contains("clips: 9"));
        assert_eq!(insert(&s, 5).unwrap().0["id"], 3);
        assert_eq!(new_clips(&[], &s), vec![9]);
    }

    #[test]
    fn arguments_are_typed() {
        let a = json!({ "n": 1.5, "s": "x", "b": true, "i": 4 });
        assert_eq!(num(&a, "n"), Ok(Some(1.5)));
        assert!(num(&a, "s").is_err());
        assert_eq!(id(&a, "i"), Ok(Some(4)));
        assert!(id(&a, "n").is_err());
        assert_eq!(flag(&a, "b"), Ok(Some(true)));
        assert!(need_text(&a, "missing").is_err());
    }
}
