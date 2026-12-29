//! The API's harmony track (`/api/harmony…`; routed in `api.rs`):
//!
//! - `GET /api/harmony[?beat=BEATS]` → `{keys: [{beat, key, tonic, mode,
//!   scale}], chords: [{beat, chord, root, bass, tones}], at?: {beat, key,
//!   chord}}`: the track, and what holds at `beat` when asked.
//! - `GET /api/harmony/parse?name=CHORD` (or `key=KEY`) → the chord's
//!   tones (or the key's scale), or why the name is not read (400).
//! - `POST /api/harmony` with the track as JSON (`{keys: [{beat, key}],
//!   chords: [{beat, chord}]}`, `"N.C."` for no chord) replaces it.
//! - `POST /api/harmony/chord?beat=BEATS&name=CHORD` and
//!   `/api/harmony/key?beat=BEATS&key=KEY` put a change at a beat
//!   (replacing one there); `/api/harmony/remove?beat=BEATS&what=chord|key`
//!   takes one away.
//! - `POST /api/harmony/detect?clip=ID[&grid=BEATS][&apply=yes]` → the
//!   clip's key and chords (scores, and the unresolved spans with their
//!   candidates); `apply=yes` writes them over the clip's span.
//!
//! Every edit is one undo step and answers with the track.

use crate::harmony::{self, read_chord, read_key, What};
use crate::studio::Shared;

/// Why a harmony request is refused: a request that cannot be read (400)
/// or one the session cannot do (409).
pub enum Refused {
    Bad(String),
    Conflict(String),
}

type Res = Result<serde_json::Value, Refused>;
type Query<'a> = &'a dyn Fn(&str) -> Option<String>;

fn bad(e: impl Into<String>) -> Refused {
    Refused::Bad(e.into())
}

fn beat(q: Query<'_>, required: bool) -> Result<Option<f64>, Refused> {
    match q("beat") {
        None if required => Err(bad("needs beat=BEATS")),
        None => Ok(None),
        Some(v) => match v.trim().parse::<f64>() {
            Ok(b) if b.is_finite() && b >= 0.0 => Ok(Some(b)),
            _ => Err(bad(format!(
                "beat needs a number of beats, 0 or more, not `{v}`"
            ))),
        },
    }
}

fn track(st: &Shared) -> serde_json::Value {
    harmony::to_json(&crate::studio::harmony(st), None)
}

/// `GET /api/harmony…`; `None` for a path that is not one.
pub fn get(st: &Shared, path: &str, q: Query<'_>) -> Option<Res> {
    Some(match path {
        "/api/harmony" => beat(q, false).map(|b| harmony::to_json(&crate::studio::harmony(st), b)),
        "/api/harmony/parse" => match (q("name"), q("key")) {
            (Some(n), _) => read_chord(&n)
                .map(|c| harmony::chord_json(&c))
                .map_err(Refused::Bad),
            (None, Some(k)) => read_key(&k)
                .map(|k| harmony::key_json(&k))
                .map_err(Refused::Bad),
            (None, None) => Err(bad("parse needs name=CHORD or key=KEY")),
        },
        _ => return None,
    })
}

/// `POST /api/harmony…`; `None` for a path that is not one.
pub fn post(st: &Shared, path: &str, q: Query<'_>, body: &[u8]) -> Option<Res> {
    let edited = |r: Result<(), String>| r.map(|()| track(st)).map_err(Refused::Conflict);
    Some(match path {
        "/api/harmony" => match serde_json::from_slice::<harmony::Harmony>(body) {
            Ok(h) => edited(crate::studio::set_harmony(st, h)),
            Err(e) => Err(bad(format!("the harmony JSON: {e}"))),
        },
        "/api/harmony/chord" => (|| {
            let b = beat(q, true)?.expect("required");
            let name = q("name").ok_or_else(|| bad("needs name=CHORD (N.C. for none)"))?;
            let c = read_chord(&name).map_err(Refused::Bad)?;
            edited(crate::studio::set_chord(st, b, c))
        })(),
        "/api/harmony/key" => (|| {
            let b = beat(q, true)?.expect("required");
            let name = q("key").ok_or_else(|| bad("needs key=KEY, e.g. D minor"))?;
            let k = read_key(&name).map_err(Refused::Bad)?;
            edited(crate::studio::set_key(st, b, k))
        })(),
        "/api/harmony/remove" => (|| {
            let b = beat(q, true)?.expect("required");
            let what = match q("what").as_deref() {
                Some("chord") => What::Chord,
                Some("key") => What::Key,
                other => return Err(bad(format!("what is chord or key, not {other:?}"))),
            };
            edited(crate::studio::remove_harmony(st, b, what))
        })(),
        "/api/harmony/detect" => (|| {
            let clip = q("clip")
                .and_then(|c| c.trim().parse::<u32>().ok())
                .ok_or_else(|| bad("detect needs clip=ID"))?;
            let grid = match q("grid") {
                None => 1.0,
                Some(g) => g
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|g| g.is_finite() && *g > 0.0)
                    .ok_or_else(|| bad(format!("grid needs beats more than 0, not `{g}`")))?,
            };
            let apply = match q("apply").as_deref() {
                None | Some("no" | "off" | "false") => false,
                Some("yes" | "on" | "true") => true,
                Some(v) => return Err(bad(format!("apply is yes or no, not `{v}`"))),
            };
            let d =
                crate::studio::detect_harmony(st, clip, grid, apply).map_err(Refused::Conflict)?;
            let mut out = d.to_json();
            out["applied"] = apply.into();
            if apply {
                out["harmony"] = track(st);
            }
            Ok(out)
        })(),
        _ => return None,
    })
}
