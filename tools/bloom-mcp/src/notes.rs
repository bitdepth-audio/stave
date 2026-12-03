//! Notes as an assistant writes them — `{beat, length, note: "F#2"}` or
//! `{key: 54}` — and back. Note names follow Bloom's piano roll (and
//! Ableton's): C3 is MIDI key 60, middle C.

use serde_json::{json, Value};

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// "C3" → 60, "F#2" → 54, "Bb-1" → 10. Case-insensitive letter; `#`/`♯`
/// sharp, `b`/`♭` flat.
pub fn key(name: &str) -> Result<u8, String> {
    let bad = || format!("`{name}` is not a note name (like C3, F#2 or Bb4; C3 = MIDI 60)");
    let mut chars = name.trim().chars().peekable();
    let pc: i32 = match chars.next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => return Err(bad()),
    };
    let mut shift = 0;
    while let Some(&c) = chars.peek() {
        match c {
            '#' | '♯' => shift += 1,
            'b' | '♭' => shift -= 1,
            _ => break,
        }
        chars.next();
    }
    let octave: i32 = chars.collect::<String>().parse().map_err(|_| bad())?;
    let k = (octave + 2) * 12 + pc + shift;
    u8::try_from(k)
        .ok()
        .filter(|k| *k <= 127)
        .ok_or_else(|| format!("`{name}` is outside MIDI's range (C-2 to G8)"))
}

/// 60 → "C3".
pub fn name(key: u8) -> String {
    format!(
        "{}{}",
        NAMES[usize::from(key % 12)],
        i32::from(key / 12) - 2
    )
}

/// A note for Bloom's API: `beat:len:key:velocity`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub beat: f64,
    pub len: f64,
    pub key: u8,
    /// 0–1.
    pub velocity: f64,
}

impl Note {
    /// From a tool argument object.
    pub fn parse(v: &Value, i: usize) -> Result<Note, String> {
        let at = |m: String| format!("notes[{i}]: {m}");
        let num = |k: &str| v.get(k).and_then(Value::as_f64);
        let beat =
            num("beat").ok_or_else(|| at("needs beat (from the clip's start, in beats)".into()))?;
        let len = num("length").ok_or_else(|| at("needs length (beats)".into()))?;
        if !(beat >= 0.0 && beat.is_finite()) {
            return Err(at(format!("beat must be 0 or more, not {beat}")));
        }
        if !(len > 0.0 && len.is_finite()) {
            return Err(at(format!("length must be more than 0, not {len}")));
        }
        let key = match (v.get("note"), v.get("key")) {
            (Some(Value::String(n)), _) => key(n).map_err(at)?,
            (_, Some(k)) => k
                .as_u64()
                .filter(|k| *k <= 127)
                .ok_or_else(|| at(format!("key must be a MIDI key 0–127, not {k}")))?
                as u8,
            (Some(other), None) => {
                return Err(at(format!("note must be a name like \"C3\", not {other}")))
            }
            (None, None) => {
                return Err(at(
                    "needs note (a name like \"C3\") or key (MIDI 0–127)".into()
                ))
            }
        };
        // 0–1, or a MIDI velocity 1–127.
        let velocity = match num("velocity") {
            None => 0.8,
            Some(x) if (0.0..=1.0).contains(&x) => x,
            Some(x) if (1.0..=127.0).contains(&x) => x / 127.0,
            Some(x) => return Err(at(format!("velocity must be 0–1 (or MIDI 1–127), not {x}"))),
        };
        Ok(Note {
            beat,
            len,
            key,
            velocity,
        })
    }

    pub fn wire(&self) -> String {
        format!(
            "{}:{}:{}:{:.4}",
            self.beat, self.len, self.key, self.velocity
        )
    }
}

/// Every note in `notes` (a tool argument array).
pub fn parse_all(notes: Option<&Value>) -> Result<Vec<Note>, String> {
    match notes {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .enumerate()
            .map(|(i, n)| Note::parse(n, i))
            .collect(),
        Some(_) => Err("notes must be an array of {beat, length, note|key, velocity}".into()),
    }
}

/// Bloom's `notes=` value.
pub fn wire_all(notes: &[Note]) -> String {
    notes.iter().map(Note::wire).collect::<Vec<_>>().join(",")
}

/// A note from Bloom's state, for an assistant to read.
pub fn describe(n: &Value) -> Value {
    let key = n["key"].as_u64().unwrap_or(0).min(127) as u8;
    let round = |x: f64| (x * 1000.0).round() / 1000.0;
    json!({ "beat": round(n["beat"].as_f64().unwrap_or(0.0)), "length": round(n["len"].as_f64().unwrap_or(0.0)), "note": name(key), "key": key, "velocity": round(n["velocity"].as_f64().unwrap_or(0.0)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_blooms_piano_roll() {
        assert_eq!(key("C3"), Ok(60));
        assert_eq!(key("c3"), Ok(60));
        assert_eq!(key("F#2"), Ok(54));
        assert_eq!(key("Gb2"), Ok(54));
        assert_eq!(key("Bb-1"), Ok(22));
        assert_eq!(key("C-2"), Ok(0));
        assert_eq!(key("G8"), Ok(127));
        assert!(key("G#8").is_err());
        assert!(key("H2").is_err());
        assert!(key("C").is_err());
        for k in 0..=127u8 {
            assert_eq!(key(&name(k)), Ok(k));
        }
    }

    #[test]
    fn notes_take_names_or_keys_and_either_velocity_scale() {
        let n = Note::parse(
            &json!({"beat": 1, "length": 0.5, "note": "E3", "velocity": 100}),
            0,
        )
        .unwrap();
        assert_eq!((n.key, (n.velocity * 127.0).round()), (64, 100.0));
        let n = Note::parse(&json!({"beat": 0, "length": 1, "key": 36}), 0).unwrap();
        assert_eq!((n.key, n.velocity), (36, 0.8));
        assert_eq!(n.wire(), "0:1:36:0.8000");
        assert!(Note::parse(&json!({"beat": 0, "length": 0, "key": 36}), 3)
            .unwrap_err()
            .starts_with("notes[3]"));
        assert!(Note::parse(&json!({"beat": 0, "length": 1}), 0).is_err());
        assert!(parse_all(Some(&json!("x"))).is_err());
    }
}
