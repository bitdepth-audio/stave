//! The API's per-note expression (`/api/note-expression`; routed in
//! `api.rs`, which also reads `/api/midi`'s notes with their tuning):
//!
//! - `GET /api/note-expression?clip=ID&note=INDEX` → `{beat, len, key,
//!   velocity, tuning, pitch: [[beat, semitones], …], timbre: […],
//!   pressure: […]}`; INDEX counts the clip's notes in order (by start,
//!   then key), as `/api/state` lists them; curve beats are from the
//!   note's start.
//! - `POST /api/note-expression?clip=ID&note=INDEX&lane=pitch|timbre|pressure&points=beat:value,…`
//!   replaces that curve (empty `points` clears it); one undo step.

use crate::note_expr::{curve, NoteExprKind};
use crate::studio::Shared;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Note;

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
        crate::studio::set_note_expression(
            &st,
            clip,
            1,
            NoteExprKind::Pitch,
            vec![[0.0, 0.0], [0.5, 2.0]],
        )
        .unwrap();
        let got = get(&st, clip, 1).unwrap();
        assert_eq!(got["key"], 64, "index 1 is the later note");
        assert_eq!(got["pitch"], serde_json::json!([[0.0, 0.0], [0.5, 2.0]]));
        assert_eq!(got["timbre"], serde_json::json!([]));
        crate::studio::undo(&st);
        assert_eq!(get(&st, clip, 1).unwrap()["pitch"], serde_json::json!([]));
        assert!(get(&st, clip, 9).is_err());
    }
}
