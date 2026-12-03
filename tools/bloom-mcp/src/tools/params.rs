//! A plugin's parameters and presets: reading them (names, values as the
//! plugin shows them), setting one by name or index, and resolving the
//! names `set_preset` and `automate` accept.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::args::{insert, need_id, num, text};
use super::schema::{integer, number_in, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "get_plugin",
            "Get plugin parameters",
            "A plugin's parameters and factory presets: each parameter's index, name, unit, current value (normalized 0-1) and the plugin's own display text for it (like \"-6.0 dB\"), plus the preset names and which one is loaded. Filter parameters with query. Names and indexes from here are what set_param, set_preset and automate take.",
            object(&[("plugin", integer("The plugin's uid (from add_plugin or get_state).")), ("query", string("Only parameters whose name contains this (case-insensitive)."))], &["plugin"]),
            get_plugin,
        )
        .read_only(),
        Tool::new(
            "set_param",
            "Set plugin parameter",
            "Set one of a plugin's parameters to a normalized value 0-1 (0 = its minimum, 1 = its maximum; get_plugin shows the current value and its display text). param is the parameter's name (exact, or a unique part of it, case-insensitive) or its index. Returns the value and display text the plugin reports after the change. An automation envelope on the parameter overrides this while it plays.",
            object(
                &[
                    ("plugin", integer("The plugin's uid.")),
                    ("param", json!({ "type": ["string", "integer"], "description": "The parameter's name or index (from get_plugin)." })),
                    ("value", number_in("Normalized value, 0-1.", 0.0, 1.0)),
                ],
                &["plugin", "param", "value"],
            ),
            set_param,
        ),
    ]
}

/// Insert `uid`'s parameters and presets, as Bloom reads them.
pub fn read(b: &mut Bloom, uid: u32) -> Result<Value, String> {
    b.get(&crate::http::target(
        "/api/plugin",
        &[("uid", uid.to_string())],
    ))
}

/// The index of the entry `want` names in `names`: an index as given, or
/// a name — exact, then a unique part (both case-insensitive).
pub fn pick(names: &[&str], want: &Value, what: &str) -> Result<usize, String> {
    if let Some(i) = want.as_u64() {
        return usize::try_from(i)
            .ok()
            .filter(|i| *i < names.len())
            .ok_or_else(|| format!("no {what} {i} (there are {})", names.len()));
    }
    let q = want
        .as_str()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("the {what} must be a name or an index, not {want}"))?;
    let low: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if let Some(i) = low.iter().position(|n| *n == q) {
        return Ok(i);
    }
    let parts: Vec<usize> = (0..low.len()).filter(|i| low[*i].contains(&q)).collect();
    match parts.as_slice() {
        [i] => Ok(*i),
        [] => {
            let some: Vec<&str> = names.iter().take(20).copied().collect();
            Err(format!(
                "no {what} matches \"{q}\" ({}: {}{})",
                if names.is_empty() {
                    "there are none".into()
                } else {
                    format!("{} in all", names.len())
                },
                some.join(", "),
                if names.len() > 20 { ", …" } else { "" }
            ))
        }
        many => Err(format!(
            "\"{q}\" matches {} {what}s: {} — name one exactly or pass its index",
            many.len(),
            many.iter()
                .take(15)
                .map(|i| names[*i])
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn param_names(view: &Value) -> Vec<&str> {
    view["params"]
        .as_array()
        .map(|ps| {
            ps.iter()
                .map(|p| p["name"].as_str().unwrap_or(""))
                .collect()
        })
        .unwrap_or_default()
}

/// The parameter `want` (name or index) of a plugin view: its index.
pub fn param_index(view: &Value, want: &Value) -> Result<u32, String> {
    pick(&param_names(view), want, "parameter").map(|i| i as u32)
}

/// The preset `want` (name or index) of a plugin view: its index.
pub fn preset_index(view: &Value, want: &Value) -> Result<usize, String> {
    let names: Vec<&str> = view["presets"]
        .as_array()
        .map(|ps| ps.iter().map(|p| p.as_str().unwrap_or("")).collect())
        .unwrap_or_default();
    if names.is_empty() {
        return Err(format!(
            "{} has no factory presets",
            view["name"].as_str().unwrap_or("the plugin")
        ));
    }
    pick(&names, want, "preset")
}

fn round(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn param_json(p: &Value) -> Value {
    let mut out = json!({ "index": p["index"], "name": p["name"], "value": round(p["value"].as_f64().unwrap_or(0.0)) });
    for k in ["display", "unit"] {
        if p[k].as_str().is_some_and(|s| !s.is_empty()) {
            out[k] = p[k].clone();
        }
    }
    if p["steps"].as_u64().is_some_and(|s| s > 0) {
        out["steps"] = p["steps"].clone();
    }
    if p["read_only"] == true {
        out["read_only"] = json!(true);
    }
    if p["automatable"] == false {
        out["automatable"] = json!(false);
    }
    out
}

fn get_plugin(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let uid = need_id(a, "plugin")?;
    let state = b.state()?;
    let (t, i) = insert(&state, uid)?;
    let (track, name) = (t["id"].clone(), i["name"].clone());
    let view = read(b, uid)?;
    let q = text(a, "query")?.map(|s| s.to_lowercase());
    let all = view["params"].as_array().cloned().unwrap_or_default();
    let params: Vec<Value> = all
        .iter()
        .filter(|p| {
            q.as_ref()
                .is_none_or(|q| p["name"].as_str().unwrap_or("").to_lowercase().contains(q))
        })
        .map(param_json)
        .collect();
    let preset = view["preset"]
        .as_u64()
        .and_then(|i| view["presets"].get(i as usize))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(
        json!({ "plugin": uid, "name": name, "track": track, "param_count": all.len(), "params": params, "presets": view["presets"], "preset": preset }),
    )
}

fn set_param(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let uid = need_id(a, "plugin")?;
    let value = num(a, "value")?.ok_or("value is required")?;
    if !(0.0..=1.0).contains(&value) {
        return Err(format!("value is normalized 0-1, not {value}"));
    }
    let state = b.state()?;
    insert(&state, uid)?;
    let view = read(b, uid)?;
    let index = param_index(&view, a.get("param").ok_or("param is required")?)?;
    let p = &view["params"][index as usize];
    if p["read_only"] == true {
        return Err(format!(
            "{} is read-only (an output, like a meter)",
            p["name"].as_str().unwrap_or("that parameter")
        ));
    }
    b.post(
        "/api/plugin",
        &[
            ("uid", uid.to_string()),
            ("op", "param".into()),
            ("index", index.to_string()),
            ("value", value.to_string()),
        ],
    )?;
    // The plugin takes the value at its next audio block: read until it shows.
    let began = Instant::now();
    let mut now = read(b, uid)?;
    while (now["params"][index as usize]["value"]
        .as_f64()
        .unwrap_or(-1.0)
        - value)
        .abs()
        > 0.02
        && began.elapsed() < Duration::from_millis(1500)
    {
        std::thread::sleep(Duration::from_millis(50));
        now = read(b, uid)?;
    }
    let mut out = param_json(&now["params"][index as usize]);
    out["plugin"] = json!(uid);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> Value {
        json!({ "uid": 4, "name": "Anvil", "presets": ["Init", "Djent Rhythm", "Clean"], "preset": 1, "params": [
            { "index": 0, "name": "Amp · Gain", "value": 0.5, "display": "5.0", "unit": "", "steps": 0, "read_only": false, "automatable": true },
            { "index": 1, "name": "Amp · Bass", "value": 0.25, "display": "-3.0 dB", "unit": "dB", "steps": 0, "read_only": false, "automatable": true },
            { "index": 2, "name": "Gate", "value": 1.0, "display": "On", "unit": "", "steps": 1, "read_only": false, "automatable": true },
        ] })
    }

    #[test]
    fn parameters_resolve_by_index_exact_name_or_unique_part() {
        let v = view();
        assert_eq!(param_index(&v, &json!(1)), Ok(1));
        assert_eq!(param_index(&v, &json!("gate")), Ok(2));
        assert_eq!(param_index(&v, &json!("bass")), Ok(1));
        assert!(param_index(&v, &json!("amp"))
            .unwrap_err()
            .contains("matches 2"));
        assert!(param_index(&v, &json!(9))
            .unwrap_err()
            .contains("no parameter 9"));
        assert!(
            param_index(&v, &json!("treble"))
                .unwrap_err()
                .contains("Amp · Gain"),
            "lists what exists"
        );
    }

    #[test]
    fn presets_resolve_by_name_and_a_plugin_without_any_says_so() {
        let v = view();
        assert_eq!(preset_index(&v, &json!("djent rhythm")), Ok(1));
        assert_eq!(preset_index(&v, &json!("clean")), Ok(2));
        assert_eq!(preset_index(&v, &json!(0)), Ok(0));
        assert!(
            preset_index(&json!({ "name": "DLS", "presets": [] }), &json!("x"))
                .unwrap_err()
                .contains("no factory presets")
        );
    }

    #[test]
    fn parameters_show_only_what_they_have() {
        let p = param_json(&view()["params"][2]);
        assert_eq!(
            p,
            json!({ "index": 2, "name": "Gate", "value": 1.0, "display": "On", "steps": 1 })
        );
    }
}
