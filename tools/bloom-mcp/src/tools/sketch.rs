//! `sketch`: a whole song idea in one call. The shorthand
//! (`crate::sketch`) becomes one fixed script, so it is one undo step
//! and all or nothing.

use serde_json::{json, Value};

use super::args::{flag, need_text, tracks};
use super::schema::{boolean, object, string};
use super::{plugins, render, Tool};
use crate::bloom::Bloom;
use crate::sketch::{self, Part, Sketch};

pub fn tools() -> Vec<Tool> {
    vec![Tool::new(
        "sketch",
        "Sketch a song idea",
        "Build or change a multi-track idea from a few lines of shorthand, in one undo step; use this first for chords, bass and drums, and the single tools for fine detail. One line per part, 4/4, from the song's start:\ntempo 96\nKeys = Anvil\nKeys chords Am7 Fmaj7 Cmaj7 G7\nBass bass A1 F1 C2 G1\nDrums C1 X.....x.X.......\nDrums D1 ....X.......X...\nchords and bass take one entry per bar (- rests; CM7 is major, Cm7 minor). A drum line is a note and its steps: 16 per bar (or 8 in all for one bar of eighths), X loud, x soft, . rest. Name = Plugin adds an instrument if the track has none (without one it is silent). Quote a name with spaces. Patterns do not repeat by themselves: write every bar. To change a part, send only that track again, with all of its lines: other tracks are left alone. A clip edited since, or one sketch did not make, is never overwritten unless replace is true.",
        object(
            &[
                ("text", string("The sketch, one line per part.")),
                ("replace", boolean("Overwrite clips that were edited by hand or not made by sketch (default false). Ask the user first.")),
                ("render", boolean("Also render the song to a WAV and report its loudness (default false).")),
            ],
            &["text"],
        ),
        run,
    )]
}

/// Commits what [`plan`] decided. It checks first that each track's clips
/// are still where the plan saw them.
const SCRIPT: &str = "
if (args.tempo !== null) daw.setTempo(args.tempo);
const made = [];
for (const t of args.tracks) {
  const track = t.id === null ? daw.addMidiTrack(t.name) : daw.requireTrack(t.id);
  if (t.id !== null) {
    const now = track.clips().map(c => [c.id, c.start, c.length]);
    if (JSON.stringify(now) !== JSON.stringify(t.saw)) throw new Error('the session changed');
  }
  for (const id of t.remove) daw.clip(id).delete();
  if (t.plugin !== null) track.addPlugin(t.plugin);
  const clip = track.addMidiClip(0, t.beats, t.notes, t.name);
  made.push({ track: track.id, clip: clip.id });
}
return made;
";
/// What Bloom (and [`SCRIPT`]) say when an edit got in between.
const CHANGED: &str = "the session changed";

/// What the script does, and what to tell the assistant about it.
#[derive(Debug)]
struct Plan {
    args: Value,
    warnings: Vec<String>,
    adds_plugin: bool,
}

/// A clip as remembered and compared: all of it but its name.
fn content(clip: &Value) -> Value {
    let mut c = clip.clone();
    if let Some(o) = c.as_object_mut() {
        o.remove("name");
    }
    c
}

fn plan_track(
    state: &Value,
    part: &Part,
    plugin: Option<&Value>,
    replace: bool,
    wrote: &dyn Fn(u64) -> Option<Value>,
    warnings: &mut Vec<String>,
) -> Result<Value, String> {
    let name = &part.name;
    let named: Vec<&Value> = tracks(state)
        .iter()
        .filter(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    let track = match named[..] {
        [] => None,
        [t] if t["kind"] != "midi" => {
            return Err(format!(
                "track {} \"{name}\" is a {} track, not MIDI: use another name",
                t["id"],
                t["kind"].as_str().unwrap_or("")
            ))
        }
        [t] if !t["frozen"].is_null() => {
            return Err(format!(
                "track {} \"{name}\" is frozen: unfreeze it first (freeze_track)",
                t["id"]
            ))
        }
        [t] => Some(t),
        _ => {
            return Err(format!(
                "{} tracks are named \"{name}\": rename one, or use another name",
                named.len()
            ))
        }
    };
    let list = |key: &str| {
        track
            .and_then(|t| t[key].as_array())
            .map_or(&[][..], Vec::as_slice)
    };
    let (clips, inserts) = (list("clips"), list("inserts"));

    let mut remove = Vec::new();
    for c in clips {
        let id = c["id"].as_u64().unwrap_or(0);
        let was = wrote(id);
        if was.as_ref() == Some(&content(c)) {
            remove.push(id);
            continue;
        }
        let start = c["start"].as_f64().unwrap_or(0.0);
        let end = start + c["length"].as_f64().unwrap_or(0.0);
        // Everything a sketch writes starts at beat 0.
        if start >= part.beats() || end <= 0.0 {
            continue;
        }
        if !replace {
            let why = if was.is_some() {
                "was edited since sketch made it"
            } else {
                "is in the way, and sketch does not remember making it"
            };
            return Err(format!("clip {id} on \"{name}\" (beats {start} to {end}) {why}. Nothing was changed. Ask the user before passing replace: true to overwrite it, or use another track name."));
        }
        // Its own clip goes whole; another's loses only what is covered.
        if was.is_some() {
            remove.push(id);
        }
    }

    let add = plugin.filter(|_| inserts.is_empty());
    if let (Some(p), Some(has)) = (plugin, inserts.first()) {
        if p["name"] != has["name"] {
            warnings.push(format!(
                "\"{name}\" keeps {}: it already had an instrument",
                has["name"].as_str().unwrap_or("its plugin")
            ));
        }
    }
    if plugin.is_none() && inserts.is_empty() {
        warnings.push(format!(
            "\"{name}\" is silent: it has no instrument (add `{name} = Plugin`, or add_plugin)"
        ));
    }
    let saw: Vec<Value> = clips
        .iter()
        .map(|c| json!([c["id"], c["start"], c["length"]]))
        .collect();
    Ok(json!({
        "id": track.map(|t| &t["id"]),
        "name": name,
        "saw": saw,
        "remove": remove,
        "plugin": add.map(|p| &p["id"]),
        "beats": part.beats(),
        "notes": part.wire(),
    }))
}

/// Decide what the sketch does to `state`. `chosen` is each track's
/// installed plugin, `wrote` a clip as sketch last left it.
fn plan(
    state: &Value,
    s: &Sketch,
    chosen: &[Option<Value>],
    replace: bool,
    wrote: &dyn Fn(u64) -> Option<Value>,
) -> Result<Plan, String> {
    let meter = (&state["transport"]["num"], &state["transport"]["den"]);
    if meter != (&json!(4), &json!(4)) {
        return Err(format!(
            "a sketch is in 4/4, and this project is in {}/{}: use add_midi_clip here",
            meter.0, meter.1
        ));
    }
    let mut warnings = Vec::new();
    let longest = s.tracks.iter().map(|t| t.bars).max().unwrap_or(0);
    for t in s.tracks.iter().filter(|t| t.bars < longest) {
        warnings.push(format!(
            "\"{}\" is {} bar(s) long and the longest part is {longest}: patterns do not repeat by themselves",
            t.name, t.bars
        ));
    }
    let planned = s
        .tracks
        .iter()
        .zip(chosen)
        .map(|(part, p)| plan_track(state, part, p.as_ref(), replace, wrote, &mut warnings))
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(Plan {
        adds_plugin: planned.iter().any(|t| !t["plugin"].is_null()),
        args: json!({ "tempo": s.tempo, "tracks": planned }),
        warnings,
    })
}

/// Each track's plugin, found by the name the sketch gives it.
fn instruments(b: &mut Bloom, s: &Sketch) -> Result<Vec<Option<Value>>, String> {
    if s.tracks.iter().all(|t| t.instrument.is_none()) {
        return Ok(vec![None; s.tracks.len()]);
    }
    let all = plugins::list(b)?;
    s.tracks
        .iter()
        .map(|t| {
            let Some(name) = &t.instrument else {
                return Ok(None);
            };
            let p = plugins::resolve(&all, name, None)?;
            if p["instrument"] != true {
                return Err(format!(
                    "{} is an effect, not an instrument: \"{}\" needs an instrument",
                    p["name"].as_str().unwrap_or(name),
                    t.name
                ));
            }
            Ok(Some(p.clone()))
        })
        .collect()
}

fn run(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let s = sketch::parse(&need_text(a, "text")?)?;
    let replace = flag(a, "replace")?.unwrap_or(false);
    let rendering = flag(a, "render")?.unwrap_or(false);

    let mut state = b.state()?;
    if let Some(was) = b.take_restart() {
        return Err(format!(
            "Bloom stopped and was started again since the last call. It is now on {}; work not saved in {was} may be lost. Nothing was changed. Tell the user, then open_project the one to work in, or call sketch again to build in this one.",
            state["folder"].as_str().unwrap_or("another project")
        ));
    }
    let chosen = instruments(b, &s)?;
    let message_before = state["error"].clone();
    let mut again = true;
    let (plan, made) = loop {
        let plan = plan(&state, &s, &chosen, replace, &|id| {
            b.sketched.get(&id).cloned()
        })?;
        let body = json!({ "code": SCRIPT, "args": plan.args, "max_steps": 1_000_000, "timeout_ms": 10_000 });
        match b.post_json_here("/api/script", &body) {
            Ok(r) => break (plan, r["result"].clone()),
            // Someone edited in between: look again, once.
            Err(e) if again && e.contains(CHANGED) => {
                again = false;
                state = b.state()?;
            }
            Err(e) => return Err(format!("{e}. Nothing was changed.")),
        }
    };

    let mut out = Vec::new();
    for (i, part) in s.tracks.iter().enumerate() {
        let mut t = json!({ "name": part.name, "track": made[i]["track"], "clip": made[i]["clip"], "bars": part.bars, "notes": part.notes.len() });
        if !plan.args["tracks"][i]["plugin"].is_null() {
            t["added"] = chosen[i]
                .as_ref()
                .map_or(Value::Null, |p| p["name"].clone());
        }
        out.push(t);
    }
    let mut out = json!({ "tracks": out });
    if let Some(bpm) = s.tempo {
        out["tempo"] = json!(bpm);
    }
    let mut warnings = plan.warnings;
    // The music is in: from here a failure is a warning, never an error.
    match b.state() {
        Ok(after) => remember(b, &after, &s, &made),
        Err(e) => warnings.push(format!("the sketch is in, but Bloom then said: {e}")),
    }
    if plan.adds_plugin {
        if let Ok(Some(e)) = plugins::load_error(b, &message_before) {
            warnings.push(format!("Bloom says: {e}"));
        }
    }
    if rendering {
        match render::render(b, &json!({})) {
            Ok(r) => out["render"] = r,
            Err(e) => warnings.push(format!("the notes are in, but the render failed: {e}")),
        }
    }
    if !warnings.is_empty() {
        out["warnings"] = json!(warnings);
    }
    Ok(out)
}

/// Keep each clip as it was made, to know later whether it was edited.
/// One that already differs is not kept, so it counts as the user's.
fn remember(b: &mut Bloom, state: &Value, s: &Sketch, made: &Value) {
    for (i, part) in s.tracks.iter().enumerate() {
        let Some(id) = made[i]["clip"].as_u64() else {
            continue;
        };
        if let Ok((_, c)) = super::args::clip(state, id as u32) {
            if c["notes"].as_array().map(Vec::len) == Some(part.notes.len()) {
                b.sketched.insert(id, content(c));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: u64, start: f64, key: u8) -> Value {
        json!({ "id": id, "name": "Keys", "start": start, "length": 8.0, "notes": [{ "beat": 0.0, "len": 1.0, "key": key, "velocity": 1.0 }] })
    }

    fn state(kind: &str, clips: &[Value]) -> Value {
        json!({ "transport": { "num": 4, "den": 4 }, "tracks": [{ "id": 7, "name": "Keys", "kind": kind, "frozen": null, "inserts": [], "clips": clips }] })
    }

    /// Plan `Keys` (2 bars) over `state`; sketch made clip 1, as `clip(1, 0, 60)`.
    fn keys(state: &Value, replace: bool) -> Result<Plan, String> {
        let s = sketch::parse("keys bass A1 C2").unwrap();
        plan(state, &s, &[None], replace, &|id| {
            (id == 1).then(|| content(&clip(1, 0.0, 60)))
        })
    }

    fn removed(p: &Plan) -> &Value {
        &p.args["tracks"][0]["remove"]
    }

    #[test]
    fn its_own_clip_is_replaced_and_one_later_in_the_song_is_kept() {
        let p = keys(
            &state("midi", &[clip(1, 0.0, 60), clip(2, 64.0, 60)]),
            false,
        )
        .unwrap();
        assert_eq!(removed(&p), &json!([1]));
        assert_eq!(p.args["tracks"][0]["id"], 7, "names match in any case");
        assert!(p.warnings[0].contains("silent"), "{:?}", p.warnings);
        let mut renamed = clip(1, 0.0, 60);
        renamed["name"] = json!("Verse");
        let p = keys(&state("midi", &[renamed]), false).unwrap();
        assert_eq!(removed(&p), &json!([1]), "a new name is not an edit");
    }

    #[test]
    fn an_edited_clip_needs_replace_whatever_the_edit() {
        let mut bent = clip(1, 0.0, 60);
        bent["notes"][0]["expression"] = json!([{ "kind": "Pitch", "points": [[0, 7]] }]);
        for edited in [clip(1, 0.0, 61), clip(1, 4.0, 60), bent] {
            let s = state("midi", &[edited]);
            let e = keys(&s, false).unwrap_err();
            assert!(e.contains("clip 1") && e.contains("was edited"), "{e}");
            assert_eq!(removed(&keys(&s, true).unwrap()), &json!([1]));
        }
        // Moved out of the way, it is the user's.
        let p = keys(&state("midi", &[clip(1, 8.0, 60)]), true).unwrap();
        assert_eq!(removed(&p), &json!([]));
    }

    #[test]
    fn a_clip_it_did_not_make_needs_replace_and_loses_only_what_is_covered() {
        let s = state("midi", &[clip(5, 4.0, 60)]);
        assert!(keys(&s, false).unwrap_err().contains("does not remember"));
        assert_eq!(removed(&keys(&s, true).unwrap()), &json!([]));
    }

    #[test]
    fn a_track_it_cannot_use_is_refused() {
        assert!(keys(&state("audio", &[]), true)
            .unwrap_err()
            .contains("audio track"));
        let mut s = state("midi", &[]);
        s["tracks"][0]["frozen"] = json!("f.wav");
        assert!(keys(&s, true).unwrap_err().contains("frozen"));
        let mut s = state("midi", &[]);
        let twin = s["tracks"][0].clone();
        s["tracks"].as_array_mut().unwrap().push(twin);
        assert!(keys(&s, true).unwrap_err().contains("2 tracks are named"));
        let mut s = state("midi", &[]);
        s["transport"]["num"] = json!(3);
        assert!(keys(&s, true).unwrap_err().contains("3/4"));
    }

    #[test]
    fn an_instrument_is_added_only_to_a_track_without_one() {
        let s = sketch::parse("Keys = Anvil\nKeys bass A1\nDrums C1 X.......").unwrap();
        let anvil = json!({ "id": "vst3:anvil", "name": "Anvil" });
        let chosen = [Some(anvil), None];
        let mut st = state("midi", &[]);
        let p = plan(&st, &s, &chosen, false, &|_| None).unwrap();
        assert!(p.adds_plugin);
        assert_eq!(p.args["tracks"][0]["plugin"], "vst3:anvil");
        assert_eq!(p.args["tracks"][1]["id"], Value::Null, "Drums is new");
        st["tracks"][0]["inserts"] = json!([{ "uid": 3, "name": "Forge" }]);
        let p = plan(&st, &s, &chosen, false, &|_| None).unwrap();
        assert!(!p.adds_plugin);
        assert!(p.warnings.iter().any(|w| w.contains("keeps Forge")));
    }
}
