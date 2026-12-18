//! MCP tools for Bloom's sandboxed JavaScript Scripts API (`run_script` and `script_api`).

use serde_json::{json, Value};

use super::args;
use super::schema::{boolean, number_in, object, string};
use super::Tool;
use crate::bloom::Bloom;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "run_script",
            "Run Bloom JavaScript script",
            "Execute sandboxed JavaScript against Bloom's DAW object model (`daw`, `Track`, `Clip`, `PluginInsert`, `daw.transport`, `daw.main`, `music`, `args`). Use this for multi-step arrangement, generative MIDI/chord/scale writing, batch clip edits, or automation curves in one call. All mutations commit atomically as one undo step and roll back completely if any error occurs; pass `dry_run: true` to validate and preview mutations without changing the session.",
            object(
                &[
                    (
                        "code",
                        string("JavaScript source code. Globals: `daw` (`daw.tracks()`, `daw.track(idOrName)`, `daw.addMidiTrack(nameOrOpts)`, `daw.addAudioTrack(...)`, `daw.addReturnTrack(...)`, `daw.setTempo(bpm)`, `daw.setTimeSignature(num, den)`, `daw.setLoop(start, len, on?)`, `daw.locate(beat)`, `daw.note(beat, len, keyOrNote, vel?)`, `daw.main`, `daw.transport`), `music` (`noteToMidi`, `midiToNote`, `scale`, `chord`, `transpose`, `dbToGain`, `gainToDb`; C3 = MIDI 60), `args` (your JSON input), `console.log`. Use `return` to return a JSON value."),
                    ),
                    (
                        "dry_run",
                        boolean("When true, executes the script and returns `result`, `logs`, and `mutations` without modifying the open session. Default false."),
                    ),
                    (
                        "args",
                        json!({
                            "type": "object",
                            "description": "Optional JSON object passed into the script as the global `args` (and `params`)."
                        }),
                    ),
                    (
                        "max_steps",
                        number_in("Optional VM step budget (1 to 1000000; default 100000).", 1.0, 1_000_000.0),
                    ),
                    (
                        "timeout_ms",
                        number_in("Optional execution timeout in milliseconds (1 to 10000; default 2000).", 1.0, 10_000.0),
                    ),
                ],
                &["code"],
            ),
            run_script,
        ),
        Tool::new(
            "script_api",
            "Bloom Scripts API reference",
            "Return the complete reference for Bloom's sandboxed JavaScript Scripts API: available globals, `daw`/`Track`/`Clip`/`PluginInsert`/`transport`/`main`/`music` properties and methods, resource limits, and an example script.",
            object(&[], &[]),
            script_api,
        )
        .read_only(),
    ]
}

fn run_script(bloom: &mut Bloom, a: &Value) -> Result<Value, String> {
    let code = args::need_text(a, "code")?;
    let dry_run = args::flag(a, "dry_run")?.unwrap_or(false);
    let script_args = match a.get("args") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(other) => return Err(format!("args must be a JSON object, not {other}")),
    };
    let mut payload = json!({
        "code": code,
        "dry_run": dry_run,
        "args": script_args,
    });
    if let Some(ms) = args::num(a, "max_steps")? {
        payload["max_steps"] = json!(ms.round() as u64);
    }
    if let Some(tms) = args::num(a, "timeout_ms")? {
        payload["timeout_ms"] = json!(tms.round() as u64);
    }
    bloom.post_json("/api/script", &[], &payload)
}

fn script_api(bloom: &mut Bloom, _a: &Value) -> Result<Value, String> {
    bloom.get("/api/script")
}
