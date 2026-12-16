//! JSON-schema building blocks shared by the tools.

use serde_json::{json, Map, Value};

/// An object schema with `props` (name → schema) and `required` names.
pub fn object(props: &[(&str, Value)], required: &[&str]) -> Value {
    let mut p = Map::new();
    for (k, v) in props {
        p.insert((*k).to_string(), v.clone());
    }
    json!({ "type": "object", "properties": p, "required": required, "additionalProperties": false })
}

pub fn number_in(description: &str, min: f64, max: f64) -> Value {
    json!({ "type": "number", "minimum": min, "maximum": max, "description": description })
}

pub fn integer(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": description })
}

pub fn string(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

pub fn boolean(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

pub fn choice(description: &str, options: &[&str]) -> Value {
    json!({ "type": "string", "enum": options, "description": description })
}

/// A track named by id or name.
pub fn track(description: &str) -> Value {
    json!({ "type": ["integer", "string"], "description": format!("{description} (a track id, or its exact name)") })
}

/// A clip id.
pub fn clip() -> Value {
    integer("The clip's id (from get_state, or returned when the clip was made).")
}

/// A position in beats from the song start.
pub fn beat(description: &str) -> Value {
    json!({ "type": "number", "minimum": 0, "description": format!("{description} In beats (quarter notes) from the song start: beat 0 is bar 1; in 4/4, bar N starts at beat 4*(N-1).") })
}

/// A curve: `[beat, value]` pairs, beats from the note's start.
pub fn points() -> Value {
    json!({
        "type": "array",
        "description": "[beat, value] pairs, beats from the note's start, in order.",
        "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
    })
}

/// MIDI notes as an assistant writes them.
pub fn notes() -> Value {
    json!({
        "type": "array",
        "description": "The notes. Each is {beat, length, note or key, velocity}: beat is from the clip's start (0 = the clip's first beat), length in beats (quarter notes), note a name like \"C3\", \"F#2\" or \"Bb4\" where C3 = MIDI 60 = middle C (Bloom's and Ableton's convention) — or key, the MIDI number 0-127 — and velocity 0-1 (or MIDI 1-127; default 0.8). A chord is several notes on the same beat.",
        "items": {
            "type": "object",
            "properties": {
                "beat": { "type": "number", "minimum": 0, "description": "Start, in beats from the clip's start." },
                "length": { "type": "number", "exclusiveMinimum": 0, "description": "Length in beats (1 = a quarter note, 0.5 = an eighth)." },
                "note": { "type": "string", "description": "Note name, C3 = MIDI 60 (middle C). Use this or key." },
                "key": { "type": "integer", "minimum": 0, "maximum": 127, "description": "MIDI key number (60 = C3 = middle C). Use this or note." },
                "velocity": { "type": "number", "minimum": 0, "maximum": 127, "description": "0-1, or MIDI 1-127. Default 0.8." },
                "tuning": { "type": "number", "minimum": -48, "maximum": 48, "description": "Optional: semitones from the key the note starts at (e.g. 0.5 = a quarter tone sharp). Default 0." },
                "expression": {
                    "type": "object",
                    "description": "Optional per-note expression (only this note moves): lanes pitch (semitones from the note), timbre and pressure (0-1), each [[beat, value], …] with beats from the note's start, linear between points. E.g. a slow bend up a whole tone: {\"pitch\": [[0,0],[2,2]]}.",
                    "properties": {
                        "pitch": points(),
                        "timbre": points(),
                        "pressure": points()
                    },
                    "additionalProperties": false
                }
            },
            "required": ["beat", "length"],
            "additionalProperties": false
        }
    })
}
