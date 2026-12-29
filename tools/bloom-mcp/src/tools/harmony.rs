//! The harmony track: the song's key signatures and chords on the
//! timeline, which Bitdepth's instruments and effects can follow.

use serde_json::{json, Value};

use super::args::{flag, need_id, need_num, need_text, num};
use super::schema::{beat, choice, clip, object, string};
use super::Tool;
use crate::bloom::Bloom;
use crate::http::target;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "get_harmony",
            "Get harmony",
            "Read the harmony track: every key change (with its scale) and chord change (with its tones), each holding from its beat until the next. With at_beat, also says which key and chord hold there.",
            object(&[("at_beat", beat("Also report what holds here."))], &[]),
            get_harmony,
        )
        .read_only(),
        Tool::new(
            "set_chord",
            "Set chord",
            "Put a chord on the harmony track at a beat (replacing one there); it holds until the next chord. Names are lead-sheet symbols: C, Am7, Bbmaj7/F, F#m7b5, G7(b9,#11), Dsus4, C6/9, Ebdim7; \"N.C.\" for no chord. A name that is not understood is refused with where it went wrong, never guessed. One undo step.",
            object(&[("beat", beat("Where the chord starts.")), ("chord", string("The chord symbol, e.g. \"Dm7\" or \"N.C.\"."))], &["beat", "chord"]),
            set_chord,
        ),
        Tool::new(
            "set_key",
            "Set key",
            "Put a key signature on the harmony track at a beat (replacing one there); it holds until the next. Keys are a tonic and a mode: \"D minor\", \"Bb major\", \"F# dorian\", \"A harmonic minor\" (modes: major, minor, dorian, phrygian, lydian, mixolydian, locrian, harmonic minor, melodic minor). One undo step.",
            object(&[("beat", beat("Where the key starts.")), ("key", string("The key, e.g. \"D minor\"."))], &["beat", "key"]),
            set_key,
        ),
        Tool::new(
            "remove_harmony",
            "Remove harmony change",
            "Take the chord or key change at a beat off the harmony track (the one before it then holds on). One undo step.",
            object(&[("beat", beat("The change's beat.")), ("what", choice("Which change.", &["chord", "key"]))], &["beat", "what"]),
            remove_harmony,
        )
        .destructive(),
        Tool::new(
            "detect_harmony",
            "Detect harmony",
            "Find the key and chords a MIDI clip plays (triads, sus, and 7, maj7, m7, m7b5, dim7, mMaj7), with a score for each. Spans where no chord stands out come back unresolved with their candidates instead of a guess. With apply, writes the result onto the harmony track over the clip's span (unresolved spans become N.C.; one undo step).",
            object(&[("clip", clip()), ("grid_beats", json!({ "type": "number", "exclusiveMinimum": 0, "description": "Chords change only on multiples of this many beats (default 1)." })), ("apply", super::schema::boolean("Write the result onto the harmony track (default false: only report)."))], &["clip"]),
            detect_harmony,
        ),
        Tool::new(
            "parse_chord",
            "Parse chord",
            "Check a chord symbol (or, with key, a key name) without changing anything: returns its root, bass and pitch classes (or the key's scale), or exactly where and why the name is not understood.",
            object(&[("chord", string("A chord symbol, e.g. \"A7b9/C#\".")), ("key", string("A key name, e.g. \"E phrygian\"."))], &[]),
            parse_chord,
        )
        .read_only(),
    ]
}

fn get_harmony(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let q: Vec<(&str, String)> = num(a, "at_beat")?
        .map(|x| ("beat", x.to_string()))
        .into_iter()
        .collect();
    b.get(&target("/api/harmony", &q))
}

fn set_chord(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let at = need_num(a, "beat")?;
    b.post(
        "/api/harmony/chord",
        &[("beat", at.to_string()), ("name", need_text(a, "chord")?)],
    )
}

fn set_key(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let at = need_num(a, "beat")?;
    b.post(
        "/api/harmony/key",
        &[("beat", at.to_string()), ("key", need_text(a, "key")?)],
    )
}

fn remove_harmony(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let at = need_num(a, "beat")?;
    let what = need_text(a, "what")?;
    if what != "chord" && what != "key" {
        return Err(format!("what is \"chord\" or \"key\", not \"{what}\""));
    }
    b.post(
        "/api/harmony/remove",
        &[("beat", at.to_string()), ("what", what)],
    )
}

fn detect_harmony(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = vec![("clip", need_id(a, "clip")?.to_string())];
    if let Some(g) = num(a, "grid_beats")? {
        q.push(("grid", g.to_string()));
    }
    if flag(a, "apply")? == Some(true) {
        q.push(("apply", "yes".into()));
    }
    b.post("/api/harmony/detect", &q)
}

fn parse_chord(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let q = match (a.get("chord"), a.get("key")) {
        (Some(_), _) => vec![("name", need_text(a, "chord")?)],
        (None, Some(_)) => vec![("key", need_text(a, "key")?)],
        (None, None) => return Err("give chord (or key)".into()),
    };
    b.get(&target("/api/harmony/parse", &q))
}
