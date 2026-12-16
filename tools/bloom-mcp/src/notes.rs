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

/// A note for Bloom's API: `beat:len:key:velocity[:tuning]`, and its
/// per-note expression (sent after it, through `/api/note-expression`).
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub beat: f64,
    pub len: f64,
    pub key: u8,
    /// 0–1.
    pub velocity: f64,
    /// Semitones from `key` the note starts at (0: the key).
    pub tuning: f64,
    /// Curves by lane (`pitch`, `timbre`, `pressure`): `[beat from the
    /// note's start, value]` points.
    pub expression: Lanes,
}

/// Per-note expression curves by lane name.
pub type Lanes = Vec<(&'static str, Vec<[f64; 2]>)>;

/// The per-note expression lanes and their value ranges.
pub const LANES: [(&str, f64, f64); 3] = [
    ("pitch", -96.0, 96.0),
    ("timbre", 0.0, 1.0),
    ("pressure", 0.0, 1.0),
];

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
        let tuning = match num("tuning") {
            None => 0.0,
            Some(t) if (-48.0..=48.0).contains(&t) => t,
            Some(t) => return Err(at(format!("tuning must be -48–48 semitones, not {t}"))),
        };
        let expression = match v.get("expression") {
            None | Some(Value::Null) => Vec::new(),
            Some(e) => parse_expression(e).map_err(at)?,
        };
        Ok(Note {
            beat,
            len,
            key,
            velocity,
            tuning,
            expression,
        })
    }

    pub fn wire(&self) -> String {
        let base = format!(
            "{}:{}:{}:{:.4}",
            self.beat, self.len, self.key, self.velocity
        );
        if self.tuning == 0.0 {
            base
        } else {
            format!("{base}:{}", self.tuning)
        }
    }
}

/// `{pitch?: [[beat, semitones], …], timbre?: […], pressure?: […]}`.
pub fn parse_expression(e: &Value) -> Result<Lanes, String> {
    let Some(map) = e.as_object() else {
        return Err(
            "expression must be {pitch, timbre, pressure}: each a list of [beat, value]".into(),
        );
    };
    if let Some(k) = map.keys().find(|k| !LANES.iter().any(|(l, ..)| l == k)) {
        return Err(format!(
            "expression has no lane `{k}` (pitch, timbre, pressure)"
        ));
    }
    let mut out = Vec::new();
    for (lane, lo, hi) in LANES {
        if let Some(points) = map.get(lane) {
            out.push((lane, parse_points(lane, points, lo, hi)?));
        }
    }
    Ok(out)
}

/// A lane's points: `[[beat, value], …]`, beats from the note's start.
pub fn parse_points(lane: &str, v: &Value, lo: f64, hi: f64) -> Result<Vec<[f64; 2]>, String> {
    let bad =
        || format!("{lane} must be a list of [beat, value] pairs (beats from the note's start)");
    v.as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|p| {
            let pair = p.as_array().filter(|a| a.len() == 2).ok_or_else(bad)?;
            let (b, x) = (
                pair[0].as_f64().ok_or_else(bad)?,
                pair[1].as_f64().ok_or_else(bad)?,
            );
            if !(b >= 0.0 && b.is_finite()) {
                return Err(format!("{lane}: beat must be 0 or more, not {b}"));
            }
            if !(lo..=hi).contains(&x) {
                return Err(format!("{lane}: value must be {lo}–{hi}, not {x}"));
            }
            Ok([b, x])
        })
        .collect()
}

/// `points=` for `/api/note-expression`.
pub fn wire_points(points: &[[f64; 2]]) -> String {
    points
        .iter()
        .map(|[b, v]| format!("{b}:{v}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Where each of `notes` lands in the clip once Bloom has them: Bloom
/// keeps a clip's notes in order of start, then key.
pub fn clip_order(notes: &[Note]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|&a, &b| {
        notes[a]
            .beat
            .total_cmp(&notes[b].beat)
            .then(notes[a].key.cmp(&notes[b].key))
    });
    let mut at = vec![0; notes.len()];
    for (place, i) in order.into_iter().enumerate() {
        at[i] = place;
    }
    at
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
        Some(_) => Err(
            "notes must be an array of {beat, length, note|key, velocity, tuning?, expression?}"
                .into(),
        ),
    }
}

/// Bloom's `notes=` value.
pub fn wire_all(notes: &[Note]) -> String {
    notes.iter().map(Note::wire).collect::<Vec<_>>().join(",")
}

/// A note from Bloom's state, for an assistant to read (its tuning and
/// which lanes carry expression, when it has them).
pub fn describe(n: &Value) -> Value {
    let key = n["key"].as_u64().unwrap_or(0).min(127) as u8;
    let round = |x: f64| (x * 1000.0).round() / 1000.0;
    let mut d = json!({ "beat": round(n["beat"].as_f64().unwrap_or(0.0)), "length": round(n["len"].as_f64().unwrap_or(0.0)), "note": name(key), "key": key, "velocity": round(n["velocity"].as_f64().unwrap_or(0.0)) });
    if let Some(t) = n["tuning"].as_f64().filter(|t| *t != 0.0) {
        d["tuning"] = json!(round(t));
    }
    if let Some(lanes) = n["expression"].as_array().filter(|a| !a.is_empty()) {
        d["expression"] = lanes.iter().map(|c| c["kind"].clone()).collect();
    }
    d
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

    #[test]
    fn notes_carry_tuning_and_expression() {
        let n = Note::parse(
            &json!({"beat": 0, "length": 1, "note": "C3", "tuning": -0.5,
                    "expression": {"pitch": [[0, 0], [0.5, 2]], "pressure": [[0, 0.2]]}}),
            0,
        )
        .unwrap();
        assert_eq!(n.wire(), "0:1:60:0.8000:-0.5");
        assert_eq!(
            n.expression,
            vec![
                ("pitch", vec![[0.0, 0.0], [0.5, 2.0]]),
                ("pressure", vec![[0.0, 0.2]])
            ]
        );
        assert_eq!(wire_points(&n.expression[0].1), "0:0,0.5:2");
        let plain = Note::parse(&json!({"beat": 1, "length": 1, "key": 62}), 0).unwrap();
        assert_eq!(
            plain.wire(),
            "1:1:62:0.8000",
            "a plain note wires as before"
        );
        for bad in [
            json!({"beat": 0, "length": 1, "key": 60, "expression": {"vibrato": []}}),
            json!({"beat": 0, "length": 1, "key": 60, "expression": {"timbre": [[0, 2]]}}),
            json!({"beat": 0, "length": 1, "key": 60, "expression": {"pitch": [[-1, 0]]}}),
            json!({"beat": 0, "length": 1, "key": 60, "tuning": 99}),
        ] {
            assert!(Note::parse(&bad, 0).is_err(), "{bad}");
        }
    }

    #[test]
    fn clip_order_is_blooms() {
        let n = |beat: f64, key: u8| Note {
            beat,
            len: 1.0,
            key,
            velocity: 0.8,
            tuning: 0.0,
            expression: Vec::new(),
        };
        assert_eq!(clip_order(&[n(1.0, 60), n(0.0, 64), n(0.0, 60)]), [2, 1, 0]);
    }
}
