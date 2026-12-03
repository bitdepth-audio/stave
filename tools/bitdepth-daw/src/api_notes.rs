//! The API's notes and per-note expression: the `/api/midi` notes
//! grammar and `/api/note-expression`.
//!
//! - `notes=beat:len:key[:velocity[:tuning]],…` — velocity 0..1 (0.8 if
//!   left out), tuning in semitones from the key (MIDI 2.0's pitch, 0 if
//!   left out). Strings without the tuning parse exactly as before.
//! - `GET /api/note-expression?clip=ID&note=INDEX` → `{beat, len, key,
//!   velocity, tuning, pitch: [[beat, semitones], …], timbre: […],
//!   pressure: […]}`; INDEX counts the clip's notes in order (by start,
//!   then key), as `/api/state` lists them; curve beats are from the
//!   note's start.
//! - `POST /api/note-expression?clip=ID&note=INDEX&lane=pitch|timbre|pressure&points=beat:value,…`
//!   replaces that curve (empty `points` clears it); one undo step.

use crate::note_expr::{curve, NoteExprKind};
use crate::session::Note;
use crate::studio::Shared;

/// `/api/midi`'s `notes=` value.
pub fn parse_notes(s: &str) -> Result<Vec<Note>, String> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| {
            let v: Vec<&str> = x.split(':').collect();
            let f = |i: usize| v.get(i).and_then(|s| finite(s));
            let bad = || format!("bad note {x:?}: beat:len:key[:velocity[:tuning]]");
            // The velocity reads as it always has (0.8 when it is not a
            // number); a tuning must be one.
            if v.len() > 5 || v.get(4).is_some_and(|s| finite(s).is_none()) {
                return Err(bad());
            }
            match (f(0), f(1), v.get(2).and_then(|s| s.parse::<u8>().ok())) {
                (Some(beat), Some(len), Some(key)) => {
                    let mut n = Note::new(beat, len, key, f(3).unwrap_or(0.8) as f32);
                    n.tuning = f(4).unwrap_or(0.0) as f32;
                    Ok(n)
                }
                _ => Err(bad()),
            }
        })
        .collect()
}

fn finite(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|x| x.is_finite())
}

/// `points=beat:value,…` (empty: none).
pub fn parse_points(s: &str) -> Result<Vec<[f32; 2]>, String> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| match x.split_once(':') {
            Some((b, v)) => match (finite(b), finite(v)) {
                (Some(b), Some(v)) if b >= 0.0 => Ok([b as f32, v as f32]),
                _ => Err(format!("bad point {x:?}: beat:value, beat 0 or more")),
            },
            None => Err(format!("bad point {x:?}: beat:value")),
        })
        .collect()
}

/// The clip's `index`th note, as `GET /api/note-expression` returns it.
pub fn get(st: &Shared, clip: u32, index: usize) -> Result<serde_json::Value, String> {
    let n = crate::studio::note(st, clip, index)?;
    let lane = |k| curve(&n.expression, k).map_or(Vec::new(), |c| c.points.clone());
    Ok(serde_json::json!({
        "beat": n.beat, "len": n.len, "key": n.key, "velocity": n.velocity, "tuning": n.tuning,
        "pitch": lane(NoteExprKind::Pitch),
        "timbre": lane(NoteExprKind::Timbre),
        "pressure": lane(NoteExprKind::Pressure),
    }))
}

/// `POST /api/note-expression`, from its query (`k` reads a key).
pub fn post(st: &Shared, k: &dyn Fn(&str) -> Option<String>) -> Result<serde_json::Value, String> {
    let (clip, index) = target(k)?;
    let lane = k("lane").unwrap_or_default();
    let kind = NoteExprKind::parse(&lane)
        .ok_or_else(|| format!("lane must be pitch, timbre or pressure, not `{lane}`"))?;
    let points = parse_points(&k("points").unwrap_or_default())?;
    crate::studio::set_note_expression(st, clip, index, kind, points)?;
    get(st, clip, index)
}

/// `clip=ID&note=INDEX`.
pub fn target(k: &dyn Fn(&str) -> Option<String>) -> Result<(u32, usize), String> {
    let clip = k("clip").and_then(|v| v.parse::<u32>().ok());
    let note = k("note").and_then(|v| v.parse::<usize>().ok());
    match (clip, note) {
        (Some(c), Some(n)) => Ok((c, n)),
        _ => Err("note-expression needs clip=ID&note=INDEX".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_note_strings_parse_as_before_and_a_fifth_field_is_the_tuning() {
        let old = parse_notes("0:1:60,1.5:0.5:64:0.25").unwrap();
        assert_eq!(
            old,
            [Note::new(0.0, 1.0, 60, 0.8), Note::new(1.5, 0.5, 64, 0.25)]
        );
        let tuned = parse_notes("2:1:62:1:-0.5").unwrap();
        assert_eq!((tuned[0].velocity, tuned[0].tuning), (1.0, -0.5));
        assert_eq!(
            parse_notes("0:1:60:loud").unwrap()[0].velocity,
            0.8,
            "as before"
        );
        assert!(parse_notes("0:1:60:0.8:x").is_err());
        assert!(parse_notes("0:1:60:0.8:0:9").is_err());
        assert!(parse_notes("0:1:300").is_err());
        assert_eq!(parse_notes("").unwrap(), []);
    }

    #[test]
    fn points_parse_and_refuse_nonsense() {
        assert_eq!(
            parse_points("0:0,0.25:2.5").unwrap(),
            [[0.0, 0.0], [0.25, 2.5]]
        );
        assert_eq!(parse_points("").unwrap(), Vec::<[f32; 2]>::new());
        assert!(parse_points("1").is_err());
        assert!(parse_points("-1:0").is_err());
        assert!(parse_points("0:NaN").is_err());
    }

    #[test]
    fn a_curve_is_set_read_back_and_undone() {
        let track = 1;
        let st = crate::studio::test_shared(vec![crate::session::Track::new(
            track,
            crate::session::Kind::Midi,
            "Keys".into(),
        )]);
        let clip = crate::studio::add_midi_clip(
            &st,
            track,
            0.0,
            4.0,
            vec![Note::new(1.0, 1.0, 64, 0.8), Note::new(0.0, 1.0, 60, 0.8)],
        )
        .unwrap();
        let q = |lane: &'static str, points: &'static str| {
            move |k: &str| match k {
                "clip" => Some(clip.to_string()),
                "note" => Some("1".into()),
                "lane" => Some(lane.into()),
                "points" => Some(points.into()),
                _ => None,
            }
        };
        let got = post(&st, &q("pitch", "0:0,0.5:2")).unwrap();
        assert_eq!(got["key"], 64, "index 1 is the later note");
        assert_eq!(got["pitch"], serde_json::json!([[0.0, 0.0], [0.5, 2.0]]));
        assert_eq!(got["timbre"], serde_json::json!([]));
        assert!(post(&st, &q("vibrato", "")).is_err());
        crate::studio::undo(&st);
        assert_eq!(get(&st, clip, 1).unwrap()["pitch"], serde_json::json!([]));
        assert!(get(&st, clip, 9).is_err());
    }
}
