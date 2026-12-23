//! Offline rendering: exporting the mixdown and stems (with loudness),
//! bouncing a track in place, and freezing one.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Tool;
use super::args::{flag, num, text, track, track_id, tracks};
use super::schema::{self, beat, boolean, choice, object, string};
use crate::bloom::Bloom;

/// How long a render waits for plugins that are still loading.
const LOADING: Duration = Duration::from_secs(30);

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "export_midi",
            "Export MIDI",
            "Write the session's MIDI tracks as a type-1 Standard MIDI File with tempo and time signature. Per-note tuning and expression are omitted and reported.",
            object(
                &[(
                    "file",
                    string("Absolute path for the .mid file (default: Exports/<project>.mid)."),
                )],
                &[],
            ),
            export_midi,
        ),
        Tool::new(
            "render",
            "Render (export)",
            "Render the song offline (faster than real time, nothing is played aloud) to WAV files and return their paths and the mixdown's loudness (integrated LUFS and true peak dBTP). range song = from the start to the end of the last clip plus the reverb tail; loop = the loop region; beats = start_beat to end_beat. stems also writes each track's post-fader output. Stems are pre-master; master controls only whether Main includes the master chain. Files go to the project's Exports folder unless folder is given.",
            object(
                &[
                    (
                        "range",
                        choice("What to render (default song).", &["song", "loop", "beats"]),
                    ),
                    ("start_beat", beat("For range beats: the start.")),
                    ("end_beat", beat("For range beats: the end.")),
                    (
                        "mixdown",
                        boolean("Write the stereo mixdown (default true)."),
                    ),
                    (
                        "stems",
                        boolean("Write one file per track too (default false)."),
                    ),
                    (
                        "master",
                        boolean(
                            "Apply the master chain to Main (default true; stems remain pre-master).",
                        ),
                    ),
                    (
                        "format",
                        choice(
                            "24 = 24-bit PCM WAV (default), 32f = 32-bit float WAV.",
                            &["24", "32f"],
                        ),
                    ),
                    (
                        "normalize",
                        boolean(
                            "Raise or lower everything so the mixdown peaks at -1 dBTP (default false).",
                        ),
                    ),
                    (
                        "folder",
                        string(
                            "Absolute folder for the files (default: the project's Exports folder).",
                        ),
                    ),
                ],
                &[],
            ),
            render,
        ),
        Tool::new(
            "bounce_track",
            "Bounce track",
            "Render a track through its plugins into audio and put it in place (one undo step): an audio track's clips are replaced by the render and its plugins removed; a MIDI track's render goes onto a new audio track and the MIDI track is muted. Returns the tracks afterwards.",
            object(
                &[("track", schema::track("The track to bounce."))],
                &["track"],
            ),
            bounce_track,
        ),
        Tool::new(
            "freeze_track",
            "Freeze track",
            "Freeze a track (render it and play the render instead of running its plugins, saving CPU; its clips and plugins are locked) or unfreeze it.",
            object(
                &[
                    ("track", schema::track("The track.")),
                    (
                        "frozen",
                        boolean("true to freeze (default), false to unfreeze."),
                    ),
                ],
                &["track"],
            ),
            freeze_track,
        ),
    ]
}

/// POST, waiting out "plugins are still loading" (they load on Bloom's
/// main thread just after they are added).
fn post_rendering(b: &mut Bloom, path: &str, q: &[(&str, String)]) -> Result<Value, String> {
    let began = Instant::now();
    loop {
        match b.post(path, q) {
            Err(e) if e.contains("still loading") && began.elapsed() < LOADING => {
                std::thread::sleep(Duration::from_millis(200))
            }
            r => return r,
        }
    }
}

fn render(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let range = match text(a, "range")?.as_deref() {
        None | Some("song") => "song".to_string(),
        Some("loop") => "loop".to_string(),
        Some("beats") => {
            let (s, e) = (
                num(a, "start_beat")?.ok_or("range beats needs start_beat")?,
                num(a, "end_beat")?.ok_or("range beats needs end_beat")?,
            );
            if !(s >= 0.0 && e > s) {
                return Err(format!("end_beat ({e}) must be after start_beat ({s})"));
            }
            format!("{s}:{e}")
        }
        Some(r) => return Err(format!("range must be song, loop or beats, not `{r}`")),
    };
    let on = |v: bool| if v { "on" } else { "off" }.to_string();
    let mut q = vec![
        ("range", range.clone()),
        ("main", on(flag(a, "mixdown")?.unwrap_or(true))),
        ("stems", on(flag(a, "stems")?.unwrap_or(false))),
        ("master", on(flag(a, "master")?.unwrap_or(true))),
        ("format", text(a, "format")?.unwrap_or_else(|| "24".into())),
        (
            "normalize",
            if flag(a, "normalize")?.unwrap_or(false) {
                "-1"
            } else {
                "none"
            }
            .to_string(),
        ),
    ];
    if let Some(f) = text(a, "folder")? {
        if !Path::new(&f).is_absolute() {
            return Err(format!("folder must be an absolute path, not `{f}`"));
        }
        q.push(("folder", f));
    }
    let r = post_rendering(b, "/api/export", &q)?;
    let mut out = json!({ "range": range, "files": r["files"], "loudness": r["loudness"] });
    if r["loudness"]["integrated_lufs"].is_null() && !r["loudness"].is_null() {
        out["note"] = json!(
            "The mixdown is silent (no measurable loudness): check that MIDI tracks have an instrument, nothing is muted, and Main's volume is up."
        );
    }
    Ok(out)
}

fn export_midi(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let mut q = Vec::new();
    if let Some(file) = text(a, "file")? {
        if !Path::new(&file).is_absolute() {
            return Err(format!("file must be an absolute path, not `{file}`"));
        }
        q.push(("file", file));
    }
    b.post("/api/export-midi", &q)
}

fn bounce_track(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    let before: Vec<Value> = tracks(&state).iter().map(|t| t["id"].clone()).collect();
    let after = post_rendering(b, "/api/bounce", &[("track", id.to_string())])?;
    let new: Vec<Value> = tracks(&after)
        .iter()
        .filter(|t| !before.contains(&t["id"]))
        .map(|t| json!({ "id": t["id"], "name": t["name"], "kind": t["kind"] }))
        .collect();
    let t = track(&after, &json!(id))?;
    Ok(
        json!({ "bounced": id, "muted": t["mute"], "new_tracks": new, "clips": t["clips"].as_array().map_or(0, Vec::len) }),
    )
}

fn freeze_track(b: &mut Bloom, a: &Value) -> Result<Value, String> {
    let state = b.state()?;
    let id = track_id(&state, a, "track")?;
    let on = flag(a, "frozen")?.unwrap_or(true);
    let after = post_rendering(
        b,
        "/api/freeze",
        &[
            ("track", id.to_string()),
            ("on", if on { "on" } else { "off" }.into()),
        ],
    )?;
    let frozen = track(&after, &json!(id))?
        .get("frozen")
        .is_some_and(|f| !f.is_null());
    Ok(json!({ "track": id, "frozen": frozen }))
}
