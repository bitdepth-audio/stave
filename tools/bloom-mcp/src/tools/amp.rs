//! Amp models: the NAM (`.nam`) and Replica captures Bloom finds, and
//! playing one (with an optional cabinet impulse response) through
//! Bitdepth Replica on a track.

use serde_json::{json, Value};

use super::args::{flag, text, track_id};
use super::schema::{boolean, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "list_models",
            "List amp models",
            "The amp, pedal and full-rig models Bloom finds (Neural Amp Modeler .nam files and Replica captures) in its model folders, each with its path, name, architecture, gear type/make/model and who captured it, plus the folders read and the cabinet impulse responses (IRs) from Bloom's captures. Filter with query (matches name, gear or path).",
            object(&[("query", string("Only models whose name, gear or path contains this (case-insensitive)."))], &[]),
            list_models,
        )
        .read_only(),
        Tool::new(
            "play_amp",
            "Play amp model",
            "Play an amp model (a .nam or .replica.json file) and/or a cabinet IR (a .wav) through Bitdepth Replica on a track. track is a track id or name, or \"new\" for a new audio track. model is a file path or the name of a model from list_models. A track that already has Replica loads into its last one unless stack is true (then a new Replica goes after it). Returns the track, the Replica plugin's uid and whether one was added.",
            object(
                &[
                    ("track", json!({ "type": ["integer", "string"], "description": "The track (id or exact name), or \"new\" for a new audio track (the default)." })),
                    ("model", string("The model: a .nam/.replica.json path, or a model name from list_models.")),
                    ("ir", string("A cabinet impulse response .wav path.")),
                    ("stack", boolean("Add another Replica after the track's last one instead of reloading it.")),
                ],
                &[],
            ),
            play_amp,
        ),
    ]
}

fn matches(m: &Value, q: &str) -> bool {
    ["name", "path", "gear_type", "gear_make", "gear_model"]
        .iter()
        .any(|k| m[*k].as_str().is_some_and(|s| s.to_lowercase().contains(q)))
}

fn model_json(m: &Value) -> Value {
    let mut out = json!({ "name": m["name"], "path": m["path"] });
    for k in [
        "architecture",
        "size",
        "gear_type",
        "gear_make",
        "gear_model",
        "tone_type",
        "modeled_by",
        "sample_rate",
        "esr",
        "error",
    ] {
        if !m[k].is_null() && m[k] != "" {
            out[k] = m[k].clone();
        }
    }
    if m["replica"] == true {
        out["replica"] = json!(true);
    }
    out
}

fn list_models(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let listing = b.get("/api/models")?;
    let q = text(a, "query")?.map(|s| s.to_lowercase());
    let models: Vec<Value> = listing["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| q.as_deref().is_none_or(|q| matches(m, q)))
        .map(model_json)
        .collect();
    let folders: Vec<Value> = listing["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| f["path"].clone())
        .collect();
    Ok(
        json!({ "count": models.len(), "models": models, "folders": folders, "irs": listing["irs"] }),
    )
}

/// The model file `want` names: a path as given, else a listed model's
/// name (exact, then a unique part, case-insensitive).
pub fn model_path(listing: &Value, want: &str) -> Result<String, String> {
    if want.contains('/') || want.ends_with(".nam") || want.ends_with(".json") {
        return Ok(want.to_string());
    }
    let models: Vec<&Value> = listing["models"]
        .as_array()
        .map(|m| m.iter().collect())
        .unwrap_or_default();
    let names: Vec<&str> = models
        .iter()
        .map(|m| m["name"].as_str().unwrap_or(""))
        .collect();
    let i = super::params::pick(&names, &json!(want), "model")?;
    models[i]["path"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "the model has no path".into())
}

fn play_amp(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let model = text(a, "model")?.filter(|m| !m.trim().is_empty());
    let ir = text(a, "ir")?.filter(|i| !i.trim().is_empty());
    if model.is_none() && ir.is_none() {
        return Err("give model and/or ir".into());
    }
    let track = match a.get("track") {
        None | Some(Value::Null) => "new".to_string(),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("new") => "new".to_string(),
        Some(_) => track_id(&b.state()?, a, "track")?.to_string(),
    };
    let mut q = vec![("track", track)];
    if let Some(m) = model {
        q.push(("model", model_path(&b.get("/api/models")?, &m)?));
    }
    if let Some(i) = ir {
        q.push(("ir", i));
    }
    if flag(a, "stack")?.unwrap_or(false) {
        q.push(("stack", "on".into()));
    }
    let placed = b.post("/api/nam", &q)?;
    Ok(
        json!({ "track": placed["track"], "plugin": placed["uid"], "added": placed["added"], "model": q.iter().find(|(k, _)| *k == "model").map(|(_, v)| v.clone()) }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_resolve_by_path_or_listed_name() {
        let listing = json!({ "models": [
            { "name": "Plexi Crunch", "path": "/m/Plexi.nam", "gear_type": "amp" },
            { "name": "Klon", "path": "/m/Klon.nam", "gear_type": "pedal" },
        ] });
        assert_eq!(model_path(&listing, "/tmp/x.nam").unwrap(), "/tmp/x.nam");
        assert_eq!(model_path(&listing, "plexi").unwrap(), "/m/Plexi.nam");
        assert!(model_path(&listing, "Mesa")
            .unwrap_err()
            .contains("Plexi Crunch"));
        assert!(matches(&listing["models"][1], "pedal"));
        assert_eq!(
            model_json(&listing["models"][0]),
            json!({ "name": "Plexi Crunch", "path": "/m/Plexi.nam", "gear_type": "amp" })
        );
    }
}
