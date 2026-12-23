//! Read and edit Bloom's global key and chord lanes.

use serde_json::{json, Value};

use super::args::{need_num, need_text};
use super::schema::{beat, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("get_harmony", "Get harmony", "Read Bloom's key and chord lanes, or the active values at a beat.", object(&[("beat", beat("Optional beat to inspect."))], &[]), get).read_only(),
        Tool::new("set_chord", "Set chord", "Set the chord at a beat. Strictly parsed chord symbols only; an invalid symbol is refused.", object(&[("beat", beat("Beat where the chord begins.")), ("chord", string("Chord symbol, such as Dm7 or A7b9."))], &["beat", "chord"]), set_chord),
        Tool::new("set_key", "Set key", "Set the key at a beat, for example D minor or F# major.", object(&[("beat", beat("Beat where the key begins.")), ("key", string("Tonic and mode."))], &["beat", "key"]), set_key),
        Tool::new("remove_harmony", "Remove harmony", "Remove the key or chord event that starts at a specific beat.", object(&[("beat", beat("Beat of the event.")), ("what", json!({"type":"string","enum":["key","chord"],"description":"Which event lane to edit."}))], &["beat", "what"]), remove),
        Tool::new("parse_chord", "Parse chord", "Return the root and pitch-class tones for a supported chord symbol.", object(&[("name", string("Chord symbol."))], &["name"]), parse).read_only(),
    ]
}

fn get(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut path = "/api/harmony".to_string();
    if let Some(beat) = super::args::num(a, "beat")? {
        path.push_str(&format!("?beat={beat}"));
    }
    b.get(&path)
}

fn edit(b: &mut Bloom, path: &str, a: &Value, extra: (&str, String)) -> Result<Value, String> {
    let beat = need_num(a, "beat")?;
    if beat < 0.0 {
        return Err("beat must be nonnegative".into());
    }
    b.post(path, &[("beat", beat.to_string()), extra])
}

fn set_chord(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    edit(b, "/api/harmony/chord", a, ("name", need_text(a, "chord")?))
}

fn set_key(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    edit(b, "/api/harmony/key", a, ("key", need_text(a, "key")?))
}

fn remove(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    edit(b, "/api/harmony/remove", a, ("what", need_text(a, "what")?))
}

fn parse(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let name = need_text(a, "name")?;
    b.get(&format!(
        "/api/harmony/parse?name={}",
        crate::http::encode(&name)
    ))
}
