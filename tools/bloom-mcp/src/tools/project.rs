//! The session as a whole: connection status, projects (new, open,
//! save), undo and redo, and reading the state back.

use std::path::Path;

use serde_json::{json, Value};

use super::args::{flag, need_text, text, tracks};
use super::schema::{boolean, object, string};
use super::{view, Tool};
use crate::bloom::{Bloom, Link};

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "bloom_status",
            "Bloom status",
            "Check the connection to Bloom (the Bitdepth DAW) and what it has open: the project folder, the audio device, whether it is playing or rendering, and any message it is showing. If no Bloom is running, this starts one headless (no window, no audio output) with a scratch project. Call this first.",
            object(&[], &[]),
            status,
        )
        .read_only(),
        Tool::new(
            "get_state",
            "Get project state",
            "The project as compact JSON: tempo, time signature, loop, every track (id, name, kind audio/midi/return, volume dB, pan, mute, solo, sends, plugins with their uids, clips with id, start/end in beats and bar.beat position). Ids from here are what the other tools take. Set include_notes to list every MIDI note (beat from the clip start, length, note name with C3 = MIDI 60).",
            object(&[("include_notes", boolean("List every note of every MIDI clip (default false: only counts)."))], &[]),
            get_state,
        )
        .read_only(),
        Tool::new(
            "describe_arrangement",
            "Describe arrangement",
            "A plain-text description of the arrangement for reasoning about the song: tempo and length, a one-character-per-bar timeline of every track, each track's mixer, plugins, sends and automation, and each clip's position with its notes grouped by beat (chords read as one line).",
            object(&[], &[]),
            describe,
        )
        .read_only(),
        Tool::new(
            "new_project",
            "New project",
            "Start a new project, replacing the open one (save it first if it matters: unsaved changes are discarded). Without dir it is made as ~/Music/Bitdepth/Untitled N. The Default template starts with two return tracks (A and B).",
            object(&[("dir", string("Folder for the new project: absolute path to a folder that does not exist yet or is empty.")), ("template", string("Template name (default \"Default\"); saved templates live in ~/Music/Bitdepth/Templates."))], &[]),
            new_project,
        )
        .destructive(),
        Tool::new(
            "import_dawproject",
            "Import DAWproject",
            "Create a new Bloom project from a .dawproject file (the open interchange format Bitwig Studio, Studio One and others save) and open it, replacing the open project (save it first if it matters). Tracks, groups, returns and sends, the mixer, audio and MIDI clips with fades, notes, tempo and meter, volume/pan/send automation and VST3/CLAP plugins with their state are mapped; audio is copied into the project. Everything that did not map exactly is returned as report and saved as Import report.txt in the project.",
            object(&[("file", string("Absolute path of the .dawproject file.")), ("into", string("Absolute folder to create the new project in (default ~/Music/Bitdepth)."))], &["file"]),
            import_dawproject,
        )
        .destructive(),
        Tool::new(
            "export_dawproject",
            "Export DAWproject",
            "Write the open project as a .dawproject file (the open interchange format Bitwig Studio, Studio One and others open), with its audio and plugin states inside. Tracks, groups, returns and sends, the mixer, audio and MIDI clips with fades, notes with their expression, tempo and meter, volume/pan/send automation and VST3/CLAP/AU plugins are written; everything that could not be is returned as report.",
            object(&[("file", string("Absolute path for the .dawproject file (default: Exports/<project>.dawproject)."))], &[]),
            export_dawproject,
        ),
        Tool::new(
            "open_project",
            "Open project",
            "Open an existing Bloom project folder (one holding session.json), replacing the open project (unsaved changes are discarded).",
            object(&[("dir", string("Absolute path of the project folder."))], &["dir"]),
            open_project,
        )
        .destructive(),
        Tool::new(
            "import_ableton_set",
            "Import Ableton Live set",
            "Create a new Bloom project from an Ableton Live 10, 11, or 12 .als set. Arrangement tracks, groups, audio and MIDI clips, notes, tempo and meter are mapped where possible. Audio files are copied into the new project. Unsupported devices, automation and other unmapped items are listed in Import report.txt and returned. The current open project may be replaced; save it first if its unsaved changes matter.",
            object(&[("file", string("Absolute path to the .als file.")), ("into", string("Optional absolute folder under which to create the new Bloom project; defaults to ~/Music/Bitdepth."))], &["file"]),
            import_ableton_set,
        )
        .destructive(),
        Tool::new(
            "save_project",
            "Save project",
            "Save the project. With dir, save a copy there (Save As: the folder must be new or empty; the audio is copied) and keep working in it.",
            object(&[("dir", string("Save As into this absolute folder path instead of saving in place."))], &[]),
            save_project,
        ),
        Tool::new(
            "collect_project",
            "Collect and Save As",
            "Save a self-contained copy of the project, copying referenced audio, Replica NAM models, and impulse responses into the project folder. Returns copied files and missing source files.",
            object(&[("dir", string("Absolute path to a new or empty destination folder."))], &["dir"]),
            collect_project,
        ),
        Tool::new("undo", "Undo", "Undo the last edit (Bloom's undo history: tracks, clips, notes, mixer, plugins, tempo).", object(&[], &[]), undo),
        Tool::new("redo", "Redo", "Redo the last edit undone with undo (any new edit clears what can be redone).", object(&[], &[]), redo),
    ]
}

fn status(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let (mode, binary) = match &b.link {
        Link::Started { started, .. } => (
            "started headless by this server (stops when the server exits)",
            Some(started.binary.display().to_string()),
        ),
        _ => ("attached to a running Bloom", None),
    };
    let d = &state["device"];
    let audio = if d["sample_rate"].as_f64().unwrap_or(0.0) > 0.0 {
        format!(
            "{} at {} Hz",
            d["output"].as_str().unwrap_or(""),
            d["sample_rate"]
        )
    } else {
        "not running yet".into()
    };
    let folder = state["folder"].as_str().unwrap_or("");
    let mut out = json!({
        "connected": true,
        "port": b.port(),
        "mode": mode,
        "project": folder,
        "scratch_project": b.scratch().is_some_and(|s| Path::new(folder) == s),
        "audio": audio,
        "transport": if state["busy"].as_str().unwrap_or("").is_empty() { "stopped" } else { state["busy"].as_str().unwrap_or("") },
        "tracks": tracks(&state).len(),
        "unsaved_changes": state["dirty"],
        "tempo": state["transport"]["tempo"],
    });
    if let Some(bin) = binary {
        out["binary"] = json!(bin);
    }
    if let Some(e) = state["error"].as_str() {
        out["bloom_message"] = json!(e);
    }
    Ok(out)
}

fn get_state(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    Ok(view::summary(
        &state,
        flag(a, "include_notes")?.unwrap_or(false),
        b.scratch().as_deref(),
    ))
}

fn describe(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    let state = b.state()?;
    Ok(Value::String(view::describe(&state)))
}

/// The project folder and its tracks, after a project change.
fn opened(state: &Value) -> Value {
    json!({
        "project": state["folder"],
        "tracks": tracks(state).iter().map(|t| json!({ "id": t["id"], "name": t["name"], "kind": t["kind"] })).collect::<Vec<_>>(),
        "tempo": state["transport"]["tempo"],
    })
}

fn absolute(dir: &str) -> Result<String, String> {
    if Path::new(dir).is_absolute() {
        Ok(dir.to_string())
    } else {
        Err(format!("dir must be an absolute path, not `{dir}`"))
    }
}

fn new_project(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = vec![(
        "template",
        text(a, "template")?.unwrap_or_else(|| "Default".into()),
    )];
    if let Some(d) = text(a, "dir")? {
        q.push(("dir", absolute(&d)?));
    }
    Ok(opened(&b.post("/api/project/new", &q)?))
}

fn open_project(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let dir = absolute(&need_text(a, "dir")?)?;
    Ok(opened(&b.post("/api/project/open", &[("dir", dir)])?))
}

fn import_ableton_set(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let file = absolute(&need_text(a, "file")?)?;
    let mut query = vec![("file", file)];
    if let Some(into) = text(a, "into")? {
        query.push(("into", absolute(&into)?));
    }
    b.post("/api/project/import-als", &query)
}

fn import_dawproject(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = vec![("file", absolute(&need_text(a, "file")?)?)];
    if let Some(into) = text(a, "into")? {
        q.push(("into", absolute(&into)?));
    }
    b.post("/api/project/import-dawproject", &q)
}

fn export_dawproject(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = Vec::new();
    if let Some(file) = text(a, "file")? {
        q.push(("file", absolute(&file)?));
    }
    b.post("/api/project/export-dawproject", &q)
}

fn save_project(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = match text(a, "dir")? {
        Some(d) => b.post("/api/project/save-as", &[("dir", absolute(&d)?)])?,
        None => {
            let folder = b.state()?["folder"].as_str().unwrap_or("").to_string();
            if b.scratch().is_some_and(|s| Path::new(&folder) == s) {
                return Err("this is the scratch project in a temporary folder: pass dir to save it somewhere it will be kept".into());
            }
            b.post("/api/project/save", &[])?
        }
    };
    Ok(json!({ "saved": state["folder"], "unsaved_changes": state["dirty"] }))
}

fn collect_project(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let dir = absolute(&need_text(a, "dir")?)?;
    b.post("/api/project/collect", &[("dir", dir)])
}

fn history(b: &mut Bloom, path: &str, key: &str, past: &str) -> Result<Value, String> {
    let label = b.state()?[key].as_str().map(str::to_string);
    let state = b.post(path, &[])?;
    Ok(json!({ past: label, "undo_next": state["undo"], "redo_next": state["redo"] }))
}

fn undo(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    history(b, "/api/undo", "undo", "undid")
}

fn redo(b: &mut Bloom, _: &Value) -> Result<Value, String> {
    history(b, "/api/redo", "redo", "redid")
}
