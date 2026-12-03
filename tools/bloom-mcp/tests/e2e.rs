//! End to end: `bloom-mcp` starts a headless Bloom (no audio device) on a
//! free port with its own settings folder, and a full session goes
//! through MCP calls — a project, a MIDI track with Apple's General MIDI
//! synth, a 4-bar chord progression at 96 BPM, arranging, mixing,
//! automation, undo — down to an offline render whose WAV must exist
//! and not be silent. Closing stdin must stop that Bloom.
//!
//! It needs a built Bloom with `--no-audio` (`bitdepth`, next to this
//! test's `bloom-mcp`, or `BLOOM_BIN`) and Apple's DLS synth (every
//! Mac has it), so it is ignored by default:
//!
//! ```text
//! cargo build -p bitdepth-daw && cargo test -p bloom-mcp -- --ignored
//! ```
//!
//! Nothing is played aloud: the headless Bloom has no audio device, and
//! Main is pulled to silence before anything plays anyway.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn send(&mut self, msg: &Value) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{msg}").unwrap();
        w.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).unwrap() > 0,
            "bloom-mcp closed stdout"
        );
        let v: Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["id"], id, "{v}");
        v
    }

    /// Call a tool; panics on a tool error. Returns its JSON (or text) result.
    fn call(&mut self, name: &str, args: Value) -> Value {
        let r = self.try_call(name, args);
        r.unwrap_or_else(|e| panic!("{name} failed: {e}"))
    }

    fn try_call(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let v = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let res = &v["result"];
        assert!(res.is_object(), "{name}: {v}");
        let text = res["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        eprintln!("{name} → {}", text.chars().take(300).collect::<String>());
        if res["isError"] == true {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn listening(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

fn bloom_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("BLOOM_BIN") {
        return PathBuf::from(p);
    }
    let here = Path::new(env!("CARGO_BIN_EXE_bloom-mcp")).with_file_name("bitdepth");
    assert!(
        here.is_file(),
        "no Bloom at {} — run `cargo build -p bitdepth-daw` first, or set BLOOM_BIN",
        here.display()
    );
    here
}

/// A C – Am – F – G progression, one bar each (4/4), as triads around C3.
fn progression() -> Vec<Value> {
    let chords: [[&str; 3]; 4] = [
        ["C3", "E3", "G3"],
        ["A2", "C3", "E3"],
        ["F2", "A2", "C3"],
        ["G2", "B2", "D3"],
    ];
    let mut notes = Vec::new();
    for (bar, chord) in chords.iter().enumerate() {
        for n in chord {
            notes.push(
                json!({ "beat": bar as f64 * 4.0, "length": 3.9, "note": n, "velocity": 100 }),
            );
        }
        notes.push(json!({ "beat": bar as f64 * 4.0, "length": 1.9, "key": 36 + [0, 9, 5, 7][bar], "velocity": 0.9 }));
    }
    notes
}

/// A 2-channel 16-bit 48 kHz WAV of a quiet 220 Hz tone, `seconds` long.
fn write_tone(path: &Path, seconds: f64) {
    let frames = (48_000.0 * seconds) as u32;
    let mut b = Vec::new();
    let data = frames * 4;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for i in 0..frames {
        let v = ((f64::from(i) / 48_000.0 * 220.0 * std::f64::consts::TAU).sin() * 0.1 * 32767.0)
            as i16;
        b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

#[test]
#[ignore = "needs a built Bloom (cargo build -p bitdepth-daw) and Apple's DLS synth"]
fn a_full_session_renders_a_non_silent_mixdown() {
    let tmp = std::env::temp_dir().join(format!(
        "bloom-mcp-e2e-{}-{}",
        std::process::id(),
        free_port()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let port = free_port();
    assert!(!listening(port));
    let mut child = Command::new(env!("CARGO_BIN_EXE_bloom-mcp"))
        .args([
            "--port",
            &port.to_string(),
            "--launch-port",
            &port.to_string(),
            "--bloom",
        ])
        .arg(bloom_bin())
        .arg("--profile")
        .arg(tmp.join("profile"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (
        child.stdin.take(),
        BufReader::new(child.stdout.take().unwrap()),
    );
    let mut c = Client {
        child,
        stdin,
        stdout,
        next: 0,
    };

    let init = c.request("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "e2e", "version": "0" } }));
    assert_eq!(init["result"]["serverInfo"]["name"], "bloom");
    c.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert!(
        c.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .len()
            >= 30
    );

    // Bloom starts headless on the first call, with no audio device.
    let status = c.call("bloom_status", json!({}));
    assert_eq!(status["port"], port);
    assert!(
        status["mode"].as_str().unwrap().contains("started"),
        "{status}"
    );
    assert!(
        status["audio"]
            .as_str()
            .unwrap()
            .contains("No audio device"),
        "{status}"
    );
    assert!(listening(port));

    let song = tmp.join("Song");
    let p = c.call("new_project", json!({ "dir": song }));
    assert_eq!(p["project"], song.display().to_string());
    // Safety first: Main to silence before anything plays (Bloom's fader bottoms out at -70 = silent).
    assert_eq!(
        c.call("set_mixer", json!({ "track": "main", "volume_db": -96 }))["main_volume_db"],
        -70.0
    );

    c.call("set_tempo", json!({ "bpm": 96 }));
    let keys = c.call("add_track", json!({ "kind": "midi", "name": "Keys" }));
    let track = keys["track"].as_u64().unwrap();
    assert_eq!(keys["name"], "Keys");
    let instruments = c.call(
        "list_plugins",
        json!({ "query": "DLS", "kind": "instrument" }),
    );
    assert!(instruments["count"].as_u64().unwrap() >= 1, "{instruments}");
    let synth = c.call(
        "add_plugin",
        json!({ "track": "Keys", "plugin": "au:aumu/dls%20/appl" }),
    );
    assert_eq!(synth["track"], track);
    assert_eq!(synth["instrument"], true, "{synth}");
    // Parameters by name: read, set (the plugin reports the new value), automate.
    let dls = synth["plugin"].clone();
    let params = c.call("get_plugin", json!({ "plugin": dls }));
    let first = params["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["read_only"].is_null() && p["steps"].is_null())
        .unwrap_or_else(|| panic!("a continuous parameter: {params}"))
        .clone();
    let name = first["name"].as_str().unwrap().to_string();
    let want = if first["value"].as_f64().unwrap() > 0.5 {
        0.25
    } else {
        0.75
    };
    let set = c.call(
        "set_param",
        json!({ "plugin": dls, "param": name.to_lowercase(), "value": want }),
    );
    assert_eq!(set["index"], first["index"], "{set}");
    assert!(
        (set["value"].as_f64().unwrap() - want).abs() < 0.02,
        "the plugin reads back what was set: {set}"
    );
    let reread = c.call("get_plugin", json!({ "plugin": dls, "query": name }));
    assert!(
        (reread["params"][0]["value"].as_f64().unwrap() - want).abs() < 0.02,
        "{reread}"
    );
    assert!(c
        .try_call(
            "set_param",
            json!({ "plugin": dls, "param": "no such knob", "value": 0.5 })
        )
        .unwrap_err()
        .contains("no parameter matches"));
    if params["presets"].as_array().is_none_or(Vec::is_empty) {
        assert!(c
            .try_call("set_preset", json!({ "plugin": dls, "preset": "Init" }))
            .unwrap_err()
            .contains("no factory presets"));
    } else {
        let p = c.call(
            "set_preset",
            json!({ "plugin": dls, "preset": params["presets"][0] }),
        );
        assert_eq!(p["preset"], 0);
    }
    let lane = c.call("automate", json!({ "param": "plugin", "plugin": dls, "plugin_param": name, "points": [{ "beat": 0, "value": 0.5 }] }));
    assert_eq!(
        lane["param"],
        format!("plugin:{dls}:{}", first["index"]),
        "the name resolved to its index: {lane}"
    );
    c.call(
        "automate",
        json!({ "param": "plugin", "plugin": dls, "plugin_param": first["index"], "points": [] }),
    );

    let clip = c.call(
        "add_midi_clip",
        json!({ "track": track, "start_beat": 0, "length_beats": 16, "notes": progression() }),
    );
    let clip_id = clip["clip"].as_u64().unwrap();
    assert_eq!(
        (clip["start_beat"].as_f64(), clip["end_beat"].as_f64()),
        (Some(0.0), Some(16.0)),
        "{clip}"
    );

    // Arranging and mixing.
    let copy = c.call("duplicate_clip", json!({ "clip": clip_id }));
    assert_eq!(
        copy["start_beat"], 16.0,
        "the copy follows the original: {copy}"
    );
    let halves = c.call("split_clip", json!({ "clip": copy["clip"], "beat": 24 }));
    assert_eq!(halves["right"]["start_beat"], 24.0);
    c.call(
        "move_clip",
        json!({ "clip": halves["right"]["clip"], "start_beat": 32 }),
    );
    c.call("delete_clip", json!({ "clip": halves["right"]["clip"] }));
    assert!(c
        .try_call("delete_clip", json!({ "clip": 9999 }))
        .unwrap_err()
        .contains("no clip 9999"));
    c.call("undo", json!({}));
    c.call("redo", json!({}));
    let returns = c.call("get_state", json!({}));
    let reverb_bus = returns["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["kind"] == "return")
        .expect("the Default template has returns")["id"]
        .clone();
    let mix = c.call("set_mixer", json!({ "track": "Keys", "volume_db": -3, "pan": -0.2, "sends": [{ "return": reverb_bus, "db": -18 }] }));
    assert_eq!(mix["volume_db"], -3.0);
    c.call("automate", json!({ "track": "Keys", "param": "volume", "points": [{ "beat": 0, "value": -12 }, { "beat": 8, "value": -3 }] }));
    c.call(
        "set_time_signature",
        json!({ "numerator": 4, "denominator": 4 }),
    );
    c.call(
        "set_loop",
        json!({ "enabled": true, "start_beat": 0, "length_beats": 16 }),
    );
    assert!(c
        .try_call(
            "add_midi_clip",
            json!({ "track": reverb_bus, "start_beat": 0, "length_beats": 4 })
        )
        .unwrap_err()
        .contains("MIDI clips go on MIDI tracks"));

    // Clip shaping: a MIDI clip trimmed in beats; an audio clip split, crossfaded, faded and trimmed.
    let keys_clip = c.call(
        "trim_clip",
        json!({ "clip": clip_id, "start_beat": 1, "end_beat": 15 }),
    );
    assert_eq!(
        (
            keys_clip["start_beat"].as_f64(),
            keys_clip["end_beat"].as_f64()
        ),
        (Some(1.0), Some(15.0)),
        "{keys_clip}"
    );
    c.call(
        "trim_clip",
        json!({ "clip": clip_id, "start_beat": 0, "end_beat": 16 }),
    );
    let wav = tmp.join("tone.wav");
    write_tone(&wav, 2.0);
    let audio = c.call("import_audio", json!({ "file": wav, "start_beat": 0 }));
    let (tone, tone_track) = (audio["clip"].as_u64().unwrap(), audio["track"].clone());
    assert!(
        (audio["end_beat"].as_f64().unwrap() - 3.2).abs() < 1e-3,
        "2 s at 96 BPM is 3.2 beats: {audio}"
    );
    let parts = c.call("split_clip", json!({ "clip": tone, "beat": 1.6 }));
    let xf = c.call("crossfade_clips", json!({ "clip": tone }));
    assert!(xf["fade_out_seconds"].as_f64().unwrap() > 0.0, "{xf}");
    assert!(c
        .try_call("crossfade_clips", json!({ "clip": clip_id }))
        .unwrap_err()
        .contains("MIDI clip"));
    let fades = c.call(
        "set_fades",
        json!({ "clip": parts["right"]["clip"], "fade_out_seconds": 0.25 }),
    );
    assert_eq!(fades["fade_out_seconds"], 0.25, "{fades}");
    assert!(c
        .try_call(
            "set_fades",
            json!({ "clip": clip_id, "fade_in_seconds": 1 })
        )
        .unwrap_err()
        .contains("only audio clips"));
    let trimmed = c.call(
        "trim_clip",
        json!({ "clip": parts["right"]["clip"], "end_beat": 3.0 }),
    );
    assert!(
        (trimmed["end_beat"].as_f64().unwrap() - 3.0).abs() < 1e-3,
        "{trimmed}"
    );
    let past = c.call(
        "trim_clip",
        json!({ "clip": parts["right"]["clip"], "end_beat": 8.0 }),
    );
    assert!(
        past["end_beat"].as_f64().unwrap() < 3.3 && past["note"].is_string(),
        "kept within the file: {past}"
    );

    // Routing and arming; record is only ever refused here (nothing armed).
    let routing = c.call("get_routing", json!({}));
    assert!(
        routing["tracks"].as_array().unwrap().len() >= 4,
        "{routing}"
    );
    let routed = c.call(
        "set_routing",
        json!({ "track": tone_track, "output": "main", "monitor": "off" }),
    );
    assert_eq!(
        (routed["output"].as_str(), routed["monitor"].as_str()),
        (Some("main"), Some("off")),
        "{routed}"
    );
    if let Some(input) = routing["inputs"].as_array().and_then(|i| i.first()) {
        assert_eq!(
            c.call(
                "set_routing",
                json!({ "track": tone_track, "input": input["name"] })
            )["input"],
            input["name"]
        );
    }
    assert!(c
        .try_call(
            "set_routing",
            json!({ "track": tone_track, "output": "Nowhere 9" })
        )
        .unwrap_err()
        .contains("no output port"));
    assert_eq!(
        c.call("arm_track", json!({ "track": tone_track, "armed": true }))["armed"],
        true
    );
    for t in c.call("get_routing", json!({}))["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["armed"] == true)
    {
        c.call("arm_track", json!({ "track": t["id"], "armed": false }));
    }
    assert!(c.call("get_routing", json!({}))["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["armed"] == false));
    assert!(c
        .try_call("record", json!({}))
        .unwrap_err()
        .contains("arm a track"));

    // Transport (silent: no device, and Main is down).
    c.call("play", json!({ "from_beat": 0 }));
    std::thread::sleep(std::time::Duration::from_millis(500));
    let playing = c.call("get_state", json!({}));
    assert_eq!(playing["transport"], "playing", "{playing}");
    c.call("stop", json!({}));
    c.call("locate", json!({ "beat": 0 }));

    let state = c.call("get_state", json!({ "include_notes": true }));
    assert_eq!(state["tempo"], 96.0);
    let t = state["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == track)
        .unwrap();
    assert_eq!(t["clips"][0]["notes"].as_array().unwrap().len(), 16);
    assert_eq!(
        t["clips"][0]["notes"][0]["note"], "C1",
        "key 36 is C1 with C3 = 60"
    );
    let text = c.call("describe_arrangement", json!({}));
    let text = text.as_str().unwrap();
    assert!(
        text.contains("96 BPM") && text.contains("Keys") && text.contains("beat 0: C1"),
        "{text}"
    );

    // Render offline with Main back at unity: the file must hold sound.
    c.call("set_mixer", json!({ "track": "main", "volume_db": 0 }));
    let out = c.call(
        "render",
        json!({ "range": "song", "stems": true, "folder": tmp.join("Exports") }),
    );
    let files = out["files"].as_array().unwrap();
    assert!(files.len() >= 2, "a mixdown and stems: {out}");
    for f in files {
        let bytes = std::fs::read(f.as_str().unwrap()).unwrap();
        assert!(
            bytes.starts_with(b"RIFF") && bytes.len() > 44 + 48_000,
            "{f} is a WAV with audio"
        );
    }
    let lufs = out["loudness"]["integrated_lufs"]
        .as_f64()
        .unwrap_or_else(|| panic!("no loudness: {out}"));
    eprintln!(
        "mixdown loudness: {} ({} files)",
        out["loudness"],
        files.len()
    );
    assert!(
        lufs > -45.0 && lufs < 0.0,
        "the mixdown is not silent: {lufs} LUFS"
    );

    // Amp models: a NAM fixture through Replica on a new track.
    let nam = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/stave-dsp/tests/reference/nam/lstm.nam")
        .canonicalize()
        .unwrap();
    let models = c.call("list_models", json!({}));
    assert!(
        models["models"].is_array() && models["folders"].is_array(),
        "{models}"
    );
    match c.try_call("play_amp", json!({ "track": "new", "model": nam })) {
        Ok(amp) => {
            assert_eq!(amp["added"], true, "{amp}");
            let again = c.call("play_amp", json!({ "track": amp["track"], "model": nam }));
            assert_eq!(
                (again["plugin"].clone(), again["added"].clone()),
                (amp["plugin"].clone(), json!(false)),
                "the track's Replica reloads: {again}"
            );
            let stacked = c.call(
                "play_amp",
                json!({ "track": amp["track"], "model": nam, "stack": true }),
            );
            assert_eq!(stacked["added"], true, "{stacked}");
        }
        Err(e) if e.contains("Replica is not installed") => {
            eprintln!("Replica not installed: play_amp skipped")
        }
        Err(e) => panic!("play_amp failed: {e}"),
    }
    assert!(c
        .try_call("play_amp", json!({ "model": "/nowhere/x.nam" }))
        .unwrap_err()
        .contains("no model file"));

    let saved = c.call("save_project", json!({}));
    assert_eq!(saved["unsaved_changes"], false);
    assert!(song.join("session.json").is_file());

    // Closing the server stops the Bloom it started.
    drop(c.stdin.take());
    let status = c.child.wait().unwrap();
    assert!(status.success(), "{status}");
    let began = std::time::Instant::now();
    while listening(port) && began.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!listening(port), "the headless Bloom was stopped");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn attach_only_never_starts_bloom() {
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_bloom-mcp"))
        .args(["--port", &port.to_string(), "--attach"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (
        child.stdin.take(),
        BufReader::new(child.stdout.take().unwrap()),
    );
    let mut c = Client {
        child,
        stdin,
        stdout,
        next: 0,
    };
    let e = c.try_call("bloom_status", json!({})).unwrap_err();
    assert!(e.contains("no Bloom is listening"), "{e}");
    assert!(!listening(port));
    drop(c.stdin.take());
    assert!(c.child.wait().unwrap().success());
}
