//! Plugins: the installed ones, and inserts on tracks — adding one by
//! name (Bitdepth's own by their short names, like "Anvil"), removing,
//! bypassing, and choosing presets.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::args::{flag, insert, insert_uids, need_id, need_text, text, track, track_id};
use super::schema::{self, boolean, choice, integer, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "list_plugins",
            "List plugins",
            "The plugins installed on this Mac that Bloom can load: Bitdepth's own first (by short name, like \"Anvil\"), then every AU, VST3 and CLAP. Each has an id, name, vendor, format, and whether it is an instrument (plays a MIDI track's notes) or an effect. Filter with query (matches name or vendor) and kind.",
            object(&[("query", string("Only plugins whose name or vendor contains this (case-insensitive).")), ("kind", choice("Only instruments or only effects (default any).", &["instrument", "effect", "any"])), ("bitdepth_only", boolean("Only Bitdepth's own plugins."))], &[]),
            list_plugins,
        )
        .read_only(),
        Tool::new(
            "add_plugin",
            "Add plugin",
            "Put a plugin at the end of a track's chain and return its uid. plugin is a name (\"Anvil\", \"DLSMusicDevice\", \"AUReverb\" — matched exactly, then as a unique part of a name) or an id from list_plugins (like \"au:aumu/dls /appl\", also accepted URL-escaped as \"au:aumu/dls%20/appl\", for Apple's built-in General MIDI synth). On a MIDI track the first plugin is the instrument that plays its notes; effects go after it. Mac-built-in instruments that always exist: DLSMusicDevice (General MIDI) and AUSampler.",
            object(&[("track", schema::track("The track.")), ("plugin", string("Plugin name or id.")), ("format", choice("Prefer this format when the plugin comes in several.", &["VST3", "AU", "CLAP"]))], &["track", "plugin"]),
            add_plugin,
        ),
        Tool::new("remove_plugin", "Remove plugin", "Take a plugin out of its track (with its automation).", object(&[("plugin", integer("The plugin's uid (from add_plugin or get_state)."))], &["plugin"]), remove_plugin).destructive(),
        Tool::new("bypass_plugin", "Bypass plugin", "Bypass a plugin (it stays loaded but out of the signal path) or bring it back.", object(&[("plugin", integer("The plugin's uid.")), ("bypassed", boolean("true to bypass, false to bring it back."))], &["plugin", "bypassed"]), bypass_plugin),
        Tool::new(
            "set_preset",
            "Set preset",
            "Load one of a plugin's factory presets, by name (exact, or a unique part of it, case-insensitive) or by its 0-based index in the plugin's list (get_plugin lists them). A plugin without factory presets is an error.",
            object(&[("plugin", integer("The plugin's uid.")), ("preset", json!({ "type": ["string", "integer"], "description": "The preset's name or 0-based index." }))], &["plugin", "preset"]),
            set_preset,
        ),
    ]
}

pub(super) fn list(b: &mut Bloom) -> Result<Vec<Value>, String> {
    b.get("/api/plugins")?
        .as_array()
        .cloned()
        .ok_or_else(|| "Bloom's plugin list was not a list".into())
}

fn list_plugins(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let q = text(a, "query")?.map(|s| s.to_lowercase());
    let kind = text(a, "kind")?.unwrap_or_else(|| "any".into());
    let only = flag(a, "bitdepth_only")?.unwrap_or(false);
    let out: Vec<Value> = list(b)?
        .into_iter()
        .filter(|p| q.as_ref().is_none_or(|q| p["name"].as_str().unwrap_or("").to_lowercase().contains(q) || p["vendor"].as_str().unwrap_or("").to_lowercase().contains(q)))
        .filter(|p| match kind.as_str() {
            "instrument" => p["instrument"].as_bool() == Some(true),
            "effect" => p["instrument"].as_bool() != Some(true),
            _ => true,
        })
        .filter(|p| !only || p["bitdepth"].as_bool() == Some(true))
        .map(|p| json!({ "id": p["id"], "name": p["name"], "vendor": p["vendor"], "format": p["format"], "instrument": p["instrument"], "bitdepth": p["bitdepth"] }))
        .collect();
    Ok(json!({ "count": out.len(), "plugins": out }))
}

fn norm(s: &str) -> String {
    let s = s.trim().to_lowercase();
    s.strip_prefix("bitdepth ").map(str::to_string).unwrap_or(s)
}

/// `%XX` escapes decoded (an invalid one is kept as written).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Rank among same-named plugins: Bitdepth's own, then the asked-for
/// format, then VST3, AU, CLAP.
fn rank(p: &Value, format: Option<&str>) -> (bool, bool, usize) {
    let f = p["format"].as_str().unwrap_or("");
    (
        p["bitdepth"].as_bool() != Some(true),
        format.is_some_and(|w| !w.eq_ignore_ascii_case(f)),
        ["VST3", "AU", "CLAP"]
            .iter()
            .position(|x| *x == f)
            .unwrap_or(3),
    )
}

/// The installed plugin `query` names.
pub fn resolve<'a>(
    plugins: &'a [Value],
    query: &str,
    format: Option<&str>,
) -> Result<&'a Value, String> {
    // An id as written, or URL-escaped ("au:aumu/dls%20/appl" for "au:aumu/dls /appl").
    let unescaped = unescape(query);
    if let Some(p) = plugins.iter().find(|p| {
        p["id"]
            .as_str()
            .is_some_and(|id| id == query || id == unescaped)
    }) {
        return Ok(p);
    }
    let q = norm(query);
    let name = |p: &Value| norm(p["name"].as_str().unwrap_or(""));
    let pick = |mut c: Vec<&'a Value>| {
        c.sort_by_key(|p| rank(p, format));
        c.first().copied()
    };
    let exact: Vec<&Value> = plugins.iter().filter(|p| name(p) == q).collect();
    if let Some(p) = pick(exact) {
        return Ok(p);
    }
    let partial: Vec<&Value> = plugins
        .iter()
        .filter(|p| {
            name(p).contains(&q)
                || format!(
                    "{} {}",
                    p["vendor"].as_str().unwrap_or("").to_lowercase(),
                    name(p)
                )
                .contains(&q)
        })
        .collect();
    let mut names: Vec<String> = partial
        .iter()
        .map(|p| p["name"].as_str().unwrap_or("").to_string())
        .collect();
    names.sort();
    names.dedup();
    match names.len() {
        0 => Err(format!(
            "no installed plugin matches \"{query}\" (call list_plugins to see them)"
        )),
        1 => pick(partial).ok_or_else(|| "unreachable".into()),
        n => Err(format!(
            "\"{query}\" matches {n} plugins: {}{} — name one exactly or pass its id",
            names
                .iter()
                .take(15)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            if n > 15 { ", …" } else { "" }
        )),
    }
}

/// What Bloom says if a plugin just added fails to load (they load on its
/// main thread a moment later), when it said `before` until then.
pub(super) fn load_error(b: &mut Bloom, before: &Value) -> Result<Option<String>, String> {
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(150));
        let s = b.state()?;
        if s["error"] != *before {
            if let Some(e) = s["error"].as_str().filter(|e| e.contains("plugin")) {
                return Ok(Some(e.to_string()));
            }
        }
    }
    Ok(None)
}

fn add_plugin(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let tid = track_id(&state, a, "track")?;
    let tr = track(&state, &json!(tid))?.clone();
    let plugins = list(b)?;
    let p = resolve(
        &plugins,
        &need_text(a, "plugin")?,
        text(a, "format")?.as_deref(),
    )?
    .clone();
    let id = p["id"].as_str().unwrap_or("").to_string();
    let before = insert_uids(&state);
    let message_before = state["error"].clone();
    let after = b.post(
        "/api/plugin",
        &[("track", tid.to_string()), ("add", id.clone())],
    )?;
    let uid = insert_uids(&after)
        .into_iter()
        .find(|u| !before.contains(u))
        .ok_or("Bloom did not add the plugin")?;
    if let Some(e) = load_error(b, &message_before)? {
        return Err(format!(
            "{} was added (uid {uid}) but Bloom says: {e}. Remove it with remove_plugin.",
            p["name"].as_str().unwrap_or("")
        ));
    }
    let mut out = json!({ "plugin": uid, "name": p["name"], "id": id, "format": p["format"], "track": tid, "instrument": p["instrument"] });
    let instrument = p["instrument"].as_bool() == Some(true);
    let first = tr["inserts"].as_array().is_none_or(Vec::is_empty);
    if tr["kind"] == "midi" && first && !instrument {
        out["note"] = json!("This is an effect, but the first plugin on a MIDI track is the one that plays its notes: add an instrument first (remove this and re-add it after).");
    } else if tr["kind"] != "midi" && instrument {
        out["note"] = json!(
            "This is an instrument on a non-MIDI track: it only plays notes on a MIDI track."
        );
    }
    Ok(out)
}

fn remove_plugin(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let uid = need_id(a, "plugin")?;
    let state = b.state()?;
    let (t, i) = insert(&state, uid)?;
    let (tid, name) = (t["id"].clone(), i["name"].clone());
    b.post(
        "/api/plugin",
        &[("uid", uid.to_string()), ("op", "remove".into())],
    )?;
    Ok(json!({ "removed": uid, "name": name, "track": tid }))
}

fn bypass_plugin(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let uid = need_id(a, "plugin")?;
    let want = flag(a, "bypassed")?.ok_or("bypassed is required")?;
    let state = b.state()?;
    let (_, i) = insert(&state, uid)?;
    if i["bypass"].as_bool() != Some(want) {
        b.post(
            "/api/plugin",
            &[("uid", uid.to_string()), ("op", "bypass".into())],
        )?;
    }
    Ok(json!({ "plugin": uid, "bypassed": want }))
}

fn set_preset(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let uid = need_id(a, "plugin")?;
    let want = a
        .get("preset")
        .filter(|v| !v.is_null())
        .ok_or("preset is required")?;
    let state = b.state()?;
    insert(&state, uid)?;
    let view = super::params::read(b, uid)?;
    let index = super::params::preset_index(&view, want)?;
    b.post(
        "/api/plugin",
        &[
            ("uid", uid.to_string()),
            ("op", "preset".into()),
            ("index", index.to_string()),
        ],
    )?;
    Ok(json!({ "plugin": uid, "preset": index, "name": view["presets"][index] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Vec<Value> {
        vec![
            json!({ "id": "vst3:anvil", "name": "Anvil", "vendor": "Bitdepth", "format": "VST3", "bitdepth": true }),
            json!({ "id": "au:aumu/dls /appl", "name": "DLSMusicDevice", "vendor": "Apple", "format": "AU", "bitdepth": false }),
            json!({ "id": "au:aufx/rvb2/appl", "name": "AUReverb2", "vendor": "Apple", "format": "AU", "bitdepth": false }),
            json!({ "id": "au:aufx/mrev/appl", "name": "AUMatrixReverb", "vendor": "Apple", "format": "AU", "bitdepth": false }),
            json!({ "id": "clap:x", "name": "Synth X", "vendor": "Y", "format": "CLAP", "bitdepth": false }),
            json!({ "id": "vst3:x", "name": "Synth X", "vendor": "Y", "format": "VST3", "bitdepth": false }),
        ]
    }

    #[test]
    fn plugins_resolve_by_name_id_or_unique_part() {
        let p = installed();
        assert_eq!(resolve(&p, "Anvil", None).unwrap()["id"], "vst3:anvil");
        assert_eq!(
            resolve(&p, "bitdepth anvil", None).unwrap()["id"],
            "vst3:anvil"
        );
        assert_eq!(
            resolve(&p, "au:aumu/dls%20/appl", None).unwrap()["name"],
            "DLSMusicDevice",
            "escaped id"
        );
        assert_eq!(
            resolve(&p, "au:aumu/dls /appl", None).unwrap()["name"],
            "DLSMusicDevice",
            "id as Bloom lists it"
        );
        assert_eq!(unescape("a%2"), "a%2");
        assert_eq!(resolve(&p, "dls", None).unwrap()["name"], "DLSMusicDevice");
        assert_eq!(
            resolve(&p, "synth x", None).unwrap()["format"],
            "VST3",
            "VST3 before CLAP"
        );
        assert_eq!(
            resolve(&p, "synth x", Some("CLAP")).unwrap()["format"],
            "CLAP"
        );
        let e = resolve(&p, "reverb", None).unwrap_err();
        assert!(
            e.contains("AUMatrixReverb") && e.contains("AUReverb2"),
            "{e}"
        );
        assert!(resolve(&p, "nothing", None)
            .unwrap_err()
            .contains("list_plugins"));
    }
}
