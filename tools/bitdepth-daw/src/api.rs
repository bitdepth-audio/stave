//! The local JSON API on 127.0.0.1: the CLI and agents drive the same
//! session the window shows.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use crate::automation::{Bp, Param};
use crate::session::{Kind, Monitor, PluginInput};
use crate::studio::*;

/// Claim the studio's port before touching its most recent project or opening an audio device.
pub fn listen(port: u16) -> Result<TcpListener, String> {
    TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("could not listen on 127.0.0.1:{port}: {e}"))
}

/// Serve the API in the background on the listener reserved at launch; returns its address.
pub fn serve(st: &Shared, listener: TcpListener) -> Result<String, String> {
    let addr = format!(
        "http://127.0.0.1:{}",
        listener.local_addr().map_err(|e| e.to_string())?.port()
    );
    let api = st.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let st = api.clone();
            std::thread::spawn(move || handle(&st, conn));
        }
    });
    Ok(addr)
}

fn state_json(st: &Shared) -> String {
    let s = snapshot(st);
    serde_json::json!({
        "busy": s.busy,
        "position": s.position,
        "device": {
            "input": s.device.input, "output": s.device.output,
            "sample_rate": s.device.sample_rate, "buffer_frames": s.device.buffer_frames,
            "input_channels": s.device.input_channels, "output_channels": s.device.output_channels,
            "latency_ms": { "input": s.device.latency_ms.0, "output": s.device.latency_ms.1 },
            "overloads": s.overloads,
            "engine": s.device.exec,
        },
        "folder": s.folder,
        "selected": s.selected,
        "io": s.io,
        "scan": s.scan,
        "undo": s.can_undo,
        "redo": s.can_redo,
        "transport": s.transport,
        "main_db": s.main_db,
        "main_limiter": { "on": s.main_strip.limiter, "ceiling_db": s.main_strip.ceiling_db },
        "main_strip": s.main_strip.strip,
        "recording_tracks": s.rec_tracks,
        "tracks": s.tracks,
        // Each loaded insert's reported latency, frames, by insert uid.
        "plugin_latency": s.latency,
        "error": s.error,
        "dirty": s.dirty,
        "recovery": s.recovery,
    })
    .to_string()
}

fn query(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| decode(v))
    })
}

/// Query value `key` as a number, if it is given. NaN and the infinities
/// are refused: the project file (JSON) cannot hold them, so one would
/// make the project unopenable.
fn number<T: std::str::FromStr + Copy + Into<f64>>(
    q: &str,
    key: &str,
) -> Result<Option<T>, String> {
    query(q, key)
        .map(|v| finite(&v).ok_or_else(|| format!("{key} needs a number, not `{v}`")))
        .transpose()
}

/// `v` as a finite number.
fn finite<T: std::str::FromStr + Copy + Into<f64>>(v: &str) -> Option<T> {
    v.parse::<T>().ok().filter(|x| (*x).into().is_finite())
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                // On the bytes: slicing the str could split a character (a raw "%aé") and panic.
                if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    out.push(v);
                    i += 2;
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn required_id(q: &str, field: &str) -> Result<u32, String> {
    query(q, field)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{field} requires an integer ID"))
}

/// Compact routing response for controllers. Plugin state blobs and MIDI notes stay in the session.
fn plugin_outputs(st: &Shared) -> serde_json::Value {
    let s = lock(st);
    let sources: Vec<_> = s.tracks().iter().filter(|t| t.kind == Kind::Midi)
        .filter_map(|t| t.inserts.first().map(|i| serde_json::json!({
            "track": t.id, "name": t.name, "insert": i.uid, "plugin": i.name, "stereo_outputs": i.stereo_outputs,
        }))).collect();
    let inputs: Vec<_> = s
        .tracks()
        .iter()
        .filter_map(|t| {
            t.plugin_input.map(|input| {
                serde_json::json!({
                    "track": t.id, "name": t.name, "plugin_input": input,
                })
            })
        })
        .collect();
    serde_json::json!({ "sources": sources, "inputs": inputs })
}

fn configure_outputs(st: &Shared, q: &str) -> Result<serde_json::Value, String> {
    let source = required_id(q, "track")?;
    let insert = required_id(q, "insert")?;
    match query(q, "mode").as_deref() {
        Some("six-drums") => {
            let tracks = setup_drum_outputs(st, source, insert)?;
            Ok(serde_json::json!({ "source": source, "insert": insert, "tracks": tracks }))
        }
        Some("stereo") => {
            restore_stereo_output(st, source, insert)?;
            Ok(serde_json::json!({ "source": source, "insert": insert, "stereo_outputs": 1 }))
        }
        _ => Err("mode must be six-drums or stereo".into()),
    }
}

fn configure_input(st: &Shared, q: &str) -> Result<serde_json::Value, String> {
    let target = required_id(q, "track")?;
    let input = match query(q, "source").as_deref() {
        Some("none") => None,
        _ => Some(PluginInput {
            track: required_id(q, "source")?,
            insert: required_id(q, "insert")?,
            bus: query(q, "bus")
                .and_then(|v| v.parse().ok())
                .ok_or("bus requires a zero-based stereo pair index")?,
        }),
    };
    set_plugin_input(st, target, input)?;
    Ok(serde_json::json!({ "track": target, "plugin_input": input }))
}

fn mixer(st: &Shared, q: &str) -> Result<(), String> {
    let id: u32 = query(q, "track")
        .and_then(|v| v.parse().ok())
        .unwrap_or(u32::MAX);
    let send = query(q, "send").map(|v| {
        // send=RETURN_ID:dB, e.g. send=4:-12
        let (r, db) = v.split_once(':').ok_or("send=RETURN_ID:dB")?;
        Ok::<_, String>((
            r.parse::<u32>().map_err(|_| "send=RETURN_ID:dB")?,
            finite::<f32>(db).ok_or("the send level needs a number")?,
        ))
    });
    let (vol, pan, send) = (
        number::<f32>(q, "volume")?,
        number::<f32>(q, "pan")?,
        send.transpose()?,
    );
    if query(q, "track").as_deref() == Some("main") {
        let (on, ceiling) = limiter_query(q)?;
        if let Some(v) = vol {
            set_main_volume(st, v);
        }
        if let Some(v) = pan {
            set_master_pan(st, v);
        }
        set_main_limiter(st, on, ceiling);
        return Ok(());
    }
    let solo = query(q, "solo").map(|v| v == "on" || v == "true");
    let monitor = match query(q, "monitor").as_deref() {
        Some("in") => Some(Monitor::In),
        Some("auto") => Some(Monitor::Auto),
        Some("off") => Some(Monitor::Off),
        _ => None,
    };
    let pre = query(q, "pre").map(|v| v == "on" || v == "true");
    // Port names; an empty output means Main.
    let input = query(q, "input");
    let output = query(q, "output");
    if let Some(port) = input {
        set_hardware_input(st, id, Some(port).filter(|v| !v.is_empty()))?;
        if vol.is_none()
            && pan.is_none()
            && solo.is_none()
            && monitor.is_none()
            && output.is_none()
            && pre.is_none()
            && send.is_none()
        {
            return Ok(());
        }
    }
    edit_track(st, id, |t| {
        if let Some(v) = vol {
            t.volume_db = v;
        }
        if let Some(v) = pan {
            t.pan = v;
        }
        if let Some(v) = solo {
            t.solo = v;
        }
        if let Some(v) = monitor {
            t.monitor = v;
        }
        if let Some(v) = output {
            t.output = Some(v).filter(|s| !s.is_empty());
        }
        if let Some(v) = pre {
            t.pre = v;
        }
        if let Some((r, db)) = send {
            t.sends.insert(r, db);
        }
    });
    Ok(())
}

/// `limiter=on|off` and `ceiling=dB` (clamped to the accepted range) for the main bus.
fn limiter_query(q: &str) -> Result<(Option<bool>, Option<f32>), String> {
    let on = match query(q, "limiter").as_deref() {
        None => None,
        Some("on" | "true") => Some(true),
        Some("off" | "false") => Some(false),
        Some(v) => return Err(format!("limiter is on or off, not `{v}`")),
    };
    let range = crate::channel_strip::CEILING_RANGE;
    let ceiling = number::<f32>(q, "ceiling")?.map(|c| c.clamp(*range.start(), *range.end()));
    Ok((on, ceiling))
}

/// A channel strip with the query's fields applied (each optional; values
/// clamped to what the strip accepts).
fn strip_query(
    mut s: crate::channel_strip::Settings,
    q: &str,
) -> Result<crate::channel_strip::Settings, String> {
    let switch = |key: &str| match query(q, key).as_deref() {
        None => Ok(None),
        Some("on" | "true") => Ok(Some(true)),
        Some("off" | "false") => Ok(Some(false)),
        Some(v) => Err(format!("{key} is on or off, not `{v}`")),
    };
    if let Some(v) = switch("eq")? {
        s.eq = v;
    }
    if let Some(v) = switch("comp")? {
        s.comp = v;
    }
    if let Some(list) = query(q, "bands") {
        let bands: Vec<f32> = list
            .split(',')
            .map(|v| finite::<f32>(v.trim()))
            .collect::<Option<_>>()
            .ok_or_else(|| format!("bands needs six numbers (dB), not `{list}`"))?;
        let bands: [f32; 6] = bands.try_into().map_err(|_| {
            format!(
                "bands needs six numbers (dB at 80, 250, 630, 1600, 4000, 10000 Hz), not `{list}`"
            )
        })?;
        s.bands = bands.map(|b| b.clamp(-12., 12.));
    }
    if let Some(v) = number::<f32>(q, "threshold")? {
        s.threshold = v.clamp(-60., 0.);
    }
    if let Some(v) = number::<f32>(q, "ratio")? {
        s.ratio = v.clamp(1., 20.);
    }
    if let Some(v) = number::<f32>(q, "attack")? {
        s.attack_ms = v.clamp(0.5, 100.);
    }
    if let Some(v) = number::<f32>(q, "release")? {
        s.release_ms = v.clamp(10., 1000.);
    }
    Ok(s)
}

/// POST /api/channel-strip: set a track's (or main's) EQ and compressor.
fn channel_strip(st: &Shared, q: &str) -> Result<crate::channel_strip::Settings, String> {
    let snap = snapshot(st);
    let (id, current) = match query(q, "track").as_deref() {
        Some("main") => (u32::MAX, snap.main_strip.strip),
        Some(v) => {
            let id: u32 = v
                .parse()
                .map_err(|_| format!("track needs a track id or main, not `{v}`"))?;
            let t = snap
                .tracks
                .iter()
                .find(|t| t.id == id)
                .ok_or_else(|| format!("no track {id}"))?;
            (id, t.strip)
        }
        None => return Err("channel-strip needs track=ID|main".into()),
    };
    let next = strip_query(current, q)?;
    if next != current {
        set_strip(st, id, next);
    }
    Ok(next)
}

fn handle(st: &Shared, mut conn: TcpStream) {
    let Ok(read) = conn.try_clone() else { return };
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut length = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).map_or(true, |n| n == 0) || h == "\r\n" {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    // A JSON body (the I/O setup), at most 1 MB.
    let mut body = vec![0u8; length.min(1 << 20)];
    if std::io::Read::read_exact(&mut reader, &mut body).is_err() {
        body.clear();
    }
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let ok = |body: String| ("200 OK", "application/json", body);
    let res: (&str, &str, String) = match (method, path) {
        ("GET", "/") => ("200 OK", "text/plain", "Bloom engine API: GET /api/state, /api/plugin-outputs, /api/devices, /api/plugins, /api/meters; POST /api/plugin-outputs?track=SOURCE&insert=UID&mode=six-drums|stereo, /api/plugin-input?track=TARGET&source=SOURCE&insert=UID&bus=ZERO_BASED (source=none disconnects), /api/tuner, /api/record, /api/stop, /api/play, /api/track?kind=audio|midi|return, /api/mixer?track=ID|main&volume=dB&pan=-1..1&solo=on|off&monitor=in|auto|off&input=PORT&output=PORT|(empty=Main)&send=RETURN:dB&pre=on|off (main also: limiter=on|off&ceiling=dBTP, -12..0), /api/channel-strip?track=ID|main&eq=on|off&bands=dB×6 (80,250,630,1600,4000,10000 Hz)&comp=on|off&threshold=dB&ratio=&attack=ms&release=ms (→ the strip), /api/automation?track=ID&param=volume|pan|send:RETURN|plugin:UID:INDEX&points=beat:value[:curve],…, /api/clip?clip=ID&op=move|trim|fade|split|duplicate|crossfade|delete&…, /api/io (JSON body: ports), /api/scan, /api/insert?track=ID&send=PORT&return=PORT[&latency=FRAMES], /api/plugin?track=ID&add=PLUGIN_ID | uid=ID&op=remove|bypass|preset&index=N | uid=ID&op=param&index=N&value=0..1 | track=ID&print=on|off, /api/midi?track=ID&start=BEATS&beats=BEATS&notes=beat:len:key[:vel],… | clip=ID&notes=…, /api/capture?kind=ir|device&out=PORT&in=PORT&level=dBFS&name=… (GET for status; op=cancel), /api/undo, /api/redo, /api/reenable, /api/automation-arm?on=on|off, /api/transport?bpm=&num=&den=&grid=&metronome=on|off&loop=on|off&loop_start=BEATS&loop_len=BEATS, /api/start?beat=BEATS, /api/select|arm|mute|delete|rename?track=ID[&name=], /api/input|output?name=, /api/buffer?frames=N, /api/engine?threads=N(0=auto)&wait=park|hybrid|spin[&spin=0..1] (rebuilds the engine on the same devices), /api/chat?text=MESSAGE (or the message as the body: sends it in the ⌘K chat window as if typed; 202 at once, 409 while a reply runs), /api/project/new?template=NAME[&dir=PATH], /api/project/open?dir=PATH, /api/project/save, /api/project/save-as?dir=PATH, /api/project/template?name=NAME, /api/project/recover?on=yes|no, /api/import?track=ID|new&file=PATH&beat=BEATS (→ {clip}), /api/export?range=song|loop|A:B&main=on|off&stems=on|off&format=24|32f&normalize=none|-1[&folder=PATH] (waits; → {files, loudness}), /api/bounce?track=ID, /api/freeze?track=ID[,ID…]&on=on|off (several freeze in one pass), /api/cancel (stops a render), /api/nam?track=ID|new&model=PATH[&ir=PATH][&stack=on] (Replica plays a .nam/.replica.json; → {track, uid, added}); GET /api/models (amp models with metadata, IRs, folders), GET /api/plugin?uid=ID (parameters: index, id, name, unit, value 0..1, display; presets); plugin development: GET /api/develop, /api/develop/job?id=N[&from=LINE]; POST /api/develop/build|validate|bench|reload?uid=ID, /api/develop/tools, /api/develop/cancel?id=N, /api/develop/settings?plugins=PATH&framework=PATH&builds=auto|host|local (state's plugin_latency: each insert's latency, frames)\n".into()),
        ("GET", "/api/channel-strip") => ok(r#"{"tuner":true}"#.into()),
        ("POST", "/api/channel-strip") => match channel_strip(st, q) {
            Ok(s) => ok(serde_json::to_string(&s).unwrap_or_default()),
            Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
        },
        ("POST", "/api/tuner") => match selected_tuner(st) {
            Ok(id) => ok(serde_json::json!({"open":true,"track":id}).to_string()),
            Err(e) => ("409 Conflict", "text/plain", e),
        },
        ("GET", "/api/plugin-outputs") => ok(plugin_outputs(st).to_string()),
        ("POST", "/api/plugin-outputs" | "/api/plugin-input") => {
            let result = if path == "/api/plugin-outputs" { configure_outputs(st, q) } else { configure_input(st, q) };
            match result {
                Ok(routes) => ok(routes.to_string()),
                Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
            }
        }
        ("GET", "/api/state") => ok(state_json(st)),
        ("POST", "/api/chat") => crate::chat::endpoint::post(st, query(q, "text"), &body),
        ("POST", "/api/import") => {
            // track=ID|new&file=PATH&beat=BEATS; answers with the new clip's id.
            let track = query(q, "track").filter(|t| t != "new").map(|t| t.parse::<u32>().map_err(|_| format!("track must be an id or `new`, not `{t}`"))).transpose();
            let beat = number::<f64>(q, "beat").map(|b| b.unwrap_or(0.0));
            let r = match (query(q, "file"), track, beat) {
                (None, ..) => Err("import needs file=PATH".to_string()),
                (_, Err(e), _) | (_, _, Err(e)) => Err(e),
                (Some(f), Ok(track), Ok(beat)) => import(st, std::path::Path::new(&f), track, beat),
            };
            match r {
                Ok(clip) => ok(serde_json::json!({ "clip": clip }).to_string()),
                Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
            }
        }
        ("GET", "/api/knobs") => ok(serde_json::to_string(&crate::studio::knobs(st)).unwrap_or_default()),
        ("POST", "/api/knob") => {
            // cc=N&uid=U&index=I maps a controller knob to a plugin parameter; cc=N alone clears it.
            let num = |k: &str| query(q, k).and_then(|v| v.parse::<u32>().ok());
            // track=ID maps a group fader (the track's volume); lo=&hi= (0..1) limit the travel.
            let frac = |k: &str, d: f32| number::<f32>(q, k).ok().flatten().map_or(d, |v| v.clamp(0.0, 1.0));
            let (lo, hi) = ((frac("lo", 0.0) * 1000.0).round() as u16, (frac("hi", 1.0) * 1000.0).round() as u16);
            let r = match (num("cc").filter(|c| *c < 128), num("uid"), num("index"), num("track")) {
                (Some(cc), _, _, Some(track)) => crate::studio::set_knob_ranged(st, cc as u8, Some(crate::session::Knob { cc: cc as u8, uid: track, index: 0, fader: true, lo, hi })),
                (Some(cc), Some(uid), Some(index), None) => crate::studio::set_knob_ranged(st, cc as u8, Some(crate::session::Knob { cc: cc as u8, uid, index, fader: false, lo, hi })),
                (Some(cc), None, _, None) => crate::studio::set_knob(st, cc as u8, None),
                _ => Err("knob needs cc=0..127 and uid=U&index=I or track=ID (lo/hi optional), or cc alone to clear".into()),
            };
            match r {
                Ok(()) => ok(serde_json::to_string(&crate::studio::knobs(st)).unwrap_or_default()),
                Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
            }
        }
        ("GET", "/api/meters") => {
            // Peaks (linear) since the last read; reading resets them (as the window's meters do).
            let m = meters(st);
            let tracks: serde_json::Map<String, serde_json::Value> = m.tracks.iter().map(|(id, p)| (id.to_string(), serde_json::json!(p))).collect();
            ok(serde_json::json!({ "main": m.main, "input": m.input, "tracks": tracks }).to_string())
        }
        // The engine's per-block load since the last POST /api/perf (which resets it).
        ("GET", "/api/perf") => match crate::studio::perf::load(st) {
            Some(v) => ok(v.to_string()),
            None => ("409 Conflict", "application/json", serde_json::json!({ "error": "no audio device" }).to_string()),
        },
        ("POST", "/api/perf") => {
            crate::studio::perf::reset(st);
            ok("{}".into())
        }
        ("GET", "/api/capture") => ok(serde_json::to_string(&capture_state(st)).unwrap_or_default()),
        ("GET", "/api/frames") => {
            let awake = crate::app::AWAKE.load(std::sync::atomic::Ordering::Relaxed);
            let why: Vec<&str> = crate::app::AWAKE_NAMES.iter().enumerate().filter(|(i, _)| awake & (1 << i) != 0).map(|(_, n)| *n).collect();
            ok(serde_json::json!({ "frames": crate::app::FRAMES.load(std::sync::atomic::Ordering::Relaxed), "full_rate_because": why }).to_string())
        },
        ("GET", "/api/plugins") => ok(serde_json::to_string(&installed(st)).unwrap_or_default()),
        // uid=ID: an insert's parameters (index, id, name, unit, normalized
        // value, display text) and presets, read on the main thread.
        ("GET", "/api/plugin") => match query(q, "uid").and_then(|v| v.parse::<u32>().ok()).ok_or_else(|| "plugin needs uid=ID".to_string()).and_then(|uid| plugin_view(st, uid)) {
            Ok(v) => ok(serde_json::to_string(&*v).unwrap_or_default()),
            Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
        },
        // Every amp model Bloom finds, described from its header, with the
        // folders read and the captures' impulse responses (studio/amp.rs).
        ("GET", "/api/models") => ok(model_listing(st).to_json().to_string()),
        ("POST", "/api/nam") => {
            // track=ID|new&model=PATH[&ir=PATH][&stack=on]: Replica plays the
            // model (and/or IR) there; a track with Replica loads it into its
            // last one unless stack=on. → {track, uid, added}
            let target = match query(q, "track").as_deref() {
                None | Some("new") => Ok(AmpTarget::NewTrack),
                Some(t) => t.parse().map(AmpTarget::Track).map_err(|_| format!("track must be an id or `new`, not `{t}`")),
            };
            let (model, ir) = (query(q, "model").filter(|m| !m.is_empty()), query(q, "ir").filter(|i| !i.is_empty()));
            let stack = query(q, "stack").is_some_and(|v| v == "on" || v == "true");
            match target.and_then(|t| play_amp(st, t, model.as_deref().map(std::path::Path::new), ir.as_deref().map(std::path::Path::new), stack)) {
                Ok(p) => ok(serde_json::to_string(&p).unwrap_or_default()),
                Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
            }
        }
        ("GET", "/api/devices") => match bitdepth_coreaudio::devices() {
            Ok(list) => ok(serde_json::Value::Array(
                list.into_iter()
                    .map(|d| serde_json::json!({
                        "name": d.name, "uid": d.uid, "inputs": d.input_channels, "outputs": d.output_channels,
                        "sample_rate": d.nominal_sample_rate, "default_input": d.is_default_input, "default_output": d.is_default_output,
                    }))
                    .collect(),
            )
            .to_string()),
            Err(e) => ("500 Error", "text/plain", e.to_string()),
        },
        ("POST", "/api/export") => match crate::export::Options::parse(&|k| query(q, k)).and_then(|o| export(st, o)).and_then(|j| j.wait()) {
            Ok(o) => ok(crate::export::outcome_json(&o).to_string()),
            Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
        },
        // Plugin development: builds, reloads, validation and bench (develop/api.rs).
        (m, p) if p.starts_with("/api/develop") => crate::develop::api::route(st, m, p, &|k| query(q, k)),
        ("POST", p) => {
            let r = match p {
                "/api/input" => set_input(st, query(q, "name").filter(|s| !s.is_empty())),
                "/api/output" => set_output(st, query(q, "name").filter(|s| !s.is_empty())),
                "/api/low-latency" => match query(q, "on").as_deref() {
                    Some("on" | "true") => crate::studio::set_low_latency(st, true),
                    Some("off" | "false") => crate::studio::set_low_latency(st, false),
                    _ => Err("low-latency needs on=on|off".into()),
                },
                "/api/buffer" => match query(q, "frames").and_then(|v| v.parse().ok()) {
                    Some(n) => set_buffer(st, n),
                    None => Err("frames needs a number".into()),
                },
                // threads=N (0 = one per performance core) & wait=park|hybrid|spin [& spin=0..1]
                "/api/engine" => {
                    let threads = query(q, "threads").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let spin = query(q, "spin").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.25);
                    let wait = match query(q, "wait").as_deref() {
                        None | Some("park") => Ok(crate::prefs::WaitChoice::Park),
                        Some("hybrid") => Ok(crate::prefs::WaitChoice::Hybrid { spin }),
                        Some("spin") => Ok(crate::prefs::WaitChoice::Spin),
                        Some(w) => Err(format!("wait={w}: park, hybrid or spin")),
                    };
                    wait.and_then(|wait| crate::studio::set_engine(st, crate::prefs::EngineChoice { threads, wait }))
                }
                "/api/record" => start_record(st),
                "/api/project/new" => request(st, Op::New(query(q, "template").unwrap_or_else(|| "Default".into()), query(q, "dir").filter(|d| !d.is_empty()).map(Into::into))),
                "/api/project/open" => query(q, "dir").ok_or_else(|| "open needs dir=PATH".to_string()).and_then(|d| request(st, Op::Open(d.into()))),
                "/api/project/save" => request(st, Op::Save),
                "/api/project/save-as" => query(q, "dir").ok_or_else(|| "save-as needs dir=PATH".to_string()).and_then(|d| request(st, Op::SaveAs(d.into()))),
                "/api/project/template" => query(q, "name").ok_or_else(|| "template needs name=NAME".to_string()).and_then(|n| request(st, Op::SaveTemplate(n))),
                "/api/project/recover" => request(st, Op::Recover(query(q, "on").is_some_and(|v| v == "yes" || v == "on" || v == "true"))),
                "/api/play" => start_play(st),
                "/api/stop" => {
                    stop(st);
                    Ok(())
                }
                "/api/start" => match number::<f64>(q, "beat") {
                    Ok(Some(b)) => { set_start(st, b); Ok(()) }
                    Ok(None) => Err("start needs beat=BEATS".into()),
                    Err(e) => Err(e),
                },
                "/api/transport" => {
                    let num = |k: &str| number::<f64>(q, k);
                    match (num("bpm"), num("num"), num("den"), num("grid"), num("loop_start"), num("loop_len")) {
                        (Ok(bpm), Ok(n), Ok(d), Ok(g), Ok(ls), Ok(ll)) => set_transport(st, |t| {
                            if let Some(v) = bpm { t.tempo = v; }
                            if let Some(v) = n { t.num = v as u32; }
                            if let Some(v) = d { t.den = v as u32; }
                            if let Some(v) = g { t.grid = v as u32; }
                            if let Some(v) = query(q, "metronome") { t.metronome = v == "on" || v == "true"; }
                            if let Some(v) = query(q, "loop") { t.looping = v == "on" || v == "true"; }
                            if let Some(v) = ls { t.loop_start = v; }
                            if let Some(v) = ll { t.loop_len = v; }
                        }),
                        (Err(e), ..) | (_, Err(e), ..) | (_, _, Err(e), ..) | (_, _, _, Err(e), ..) | (.., Err(e), _) | (.., Err(e)) => Err(e),
                    }
                }
                "/api/mixer" => mixer(st, q),
                "/api/io" => serde_json::from_slice::<crate::prefs::IoSetup>(&body).map_err(|e| format!("the I/O setup JSON: {e}")).and_then(|io| set_io(st, io)),
                "/api/scan" => start_scan(st),
                "/api/insert" => {
                    // track=ID&send=PORT&return=PORT[&latency=FRAMES]; no send removes it.
                    let id: u32 = query(q, "track").and_then(|v| v.parse().ok()).unwrap_or(u32::MAX);
                    let insert = query(q, "send").filter(|s| !s.is_empty()).map(|send| crate::session::HwInsert {
                        send,
                        ret: query(q, "return").unwrap_or_default(),
                        latency: query(q, "latency").and_then(|v| v.parse().ok()).unwrap_or(0),
                    });
                    set_insert(st, id, insert);
                    Ok(())
                }
                "/api/plugin" => {
                    // track=ID&add=PLUGIN_ID | uid=ID&op=remove|bypass|preset&index=N | uid=ID&op=param&index=N&value=0..1 | track=ID&print=on|off
                    let num = |k: &str| query(q, k).and_then(|v| v.parse::<u32>().ok());
                    match (num("track"), query(q, "add"), num("uid"), query(q, "op").as_deref(), query(q, "print").as_deref()) {
                        (Some(t), Some(id), ..) => add_insert(st, t, &id).map(|_| ()),
                        (Some(t), None, _, _, Some(p)) => {
                            set_print(st, t, p == "on");
                            Ok(())
                        }
                        (_, _, Some(uid), Some("remove"), _) => {
                            remove_insert(st, uid);
                            Ok(())
                        }
                        (_, _, Some(uid), Some("bypass"), _) => {
                            toggle_bypass(st, uid);
                            Ok(())
                        }
                        (_, _, Some(uid), Some("param"), _) => match (num("index"), number::<f64>(q, "value")) {
                            (Some(index), Ok(Some(v))) => set_plugin_param(st, uid, index, v),
                            (_, Err(e)) => Err(e),
                            _ => Err("op=param needs index=N&value=0..1".into()),
                        },
                        (_, _, Some(uid), Some("preset"), _) => {
                            apply_plugin_preset(st, uid, num("index").unwrap_or(0) as usize);
                            Ok(())
                        }
                        _ => Err("track=ID&add=PLUGIN_ID, uid=ID&op=remove|bypass|preset[&index=N], uid=ID&op=param&index=N&value=0..1, or track=ID&print=on|off".into()),
                    }
                }
                "/api/capture" => {
                    // kind=ir|device&out=PORT&in=PORT&level=dBFS&name=… (op=cancel stops one)
                    if query(q, "op").as_deref() == Some("cancel") {
                        cancel_capture(st);
                        Ok(())
                    } else {
                        let kind = if query(q, "kind").as_deref() == Some("ir") { CaptureKind::Ir } else { CaptureKind::Device };
                        let level = query(q, "level").and_then(|v| v.parse().ok()).unwrap_or(-18.0);
                        start_capture(st, kind, &query(q, "out").unwrap_or_default(), &query(q, "in").unwrap_or_default(), level, &query(q, "name").unwrap_or_default())
                    }
                }
                "/api/midi" => {
                    // track=ID&start=BEATS&beats=BEATS[&notes=…] makes a clip; clip=ID&notes=… replaces its notes.
                    // notes=beat:len:key[:velocity 0..1],…  (beats from the clip's start)
                    let notes: Result<Vec<crate::session::Note>, String> = query(q, "notes")
                        .unwrap_or_default()
                        .split(',')
                        .filter(|x| !x.is_empty())
                        .map(|x| {
                            let v: Vec<&str> = x.split(':').collect();
                            let f = |i: usize| v.get(i).and_then(|s| finite::<f64>(s));
                            match (f(0), f(1), v.get(2).and_then(|s| s.parse::<u8>().ok())) {
                                (Some(beat), Some(len), Some(key)) => Ok(crate::session::Note { beat, len, key, velocity: f(3).unwrap_or(0.8) as f32 }),
                                _ => Err(format!("bad note {x:?}: beat:len:key[:velocity]")),
                            }
                        })
                        .collect();
                    let span = number::<f64>(q, "start").and_then(|a| Ok((a.unwrap_or(0.0), number::<f64>(q, "beats")?.unwrap_or(4.0))));
                    notes.and_then(|notes| match (query(q, "clip").and_then(|v| v.parse::<u32>().ok()), query(q, "track").and_then(|v| v.parse::<u32>().ok())) {
                        (Some(clip), _) => set_notes(st, clip, notes, None),
                        (None, Some(track)) => span.and_then(|(start, beats)| add_midi_clip(st, track, start, beats, notes)).map(|_| ()),
                        _ => Err("track=ID&start=&beats=[&notes=] or clip=ID&notes=".into()),
                    })
                }
                "/api/automation" => {
                    // track=ID&param=volume|pan|send:RETURN&points=beat:value[:curve],…  (empty points clears it)
                    let id: u32 = query(q, "track").and_then(|v| v.parse().ok()).unwrap_or(u32::MAX);
                    let param = match query(q, "param").as_deref() {
                        Some("volume") => Ok(Param::Volume),
                        Some("pan") => Ok(Param::Pan),
                        Some(p) if p.starts_with("plugin:") => p[7..]
                            .split_once(':')
                            .and_then(|(u, i)| Some(Param::Plugin { insert: u.parse().ok()?, index: i.parse().ok()? }))
                            .ok_or_else(|| "plugin:UID:INDEX".to_string()),
                        Some(p) if p.starts_with("send:") => p[5..].parse().map(Param::Send).map_err(|_| "send:RETURN_ID".to_string()),
                        _ => Err("param must be volume, pan or send:RETURN_ID".to_string()),
                    };
                    let points: Result<Vec<Bp>, String> = query(q, "points")
                        .unwrap_or_default()
                        .split(',')
                        .filter(|p| !p.is_empty())
                        .map(|p| {
                            let f: Vec<&str> = p.split(':').collect();
                            let n = |i: usize| f.get(i).map(|v| finite::<f64>(v).ok_or_else(|| format!("bad point `{p}`"))).transpose();
                            Ok(Bp { beat: n(0)?.ok_or("point needs beat:value")?, value: n(1)?.ok_or("point needs beat:value")? as f32, curve: n(2)?.unwrap_or(0.0) as f32 })
                        })
                        .collect();
                    match (param, points) {
                        (Ok(param), Ok(points)) => {
                            set_envelope(st, id, param, points, None);
                            Ok(())
                        }
                        (Err(e), _) | (_, Err(e)) => Err(e),
                    }
                }
                "/api/bounce" => match query(q, "track").and_then(|v| v.parse().ok()) {
                    Some(id) => bounce(st, id).and_then(|j| j.wait()).map(|_| ()),
                    None => Err("bounce needs track=ID".into()),
                },
                "/api/freeze" => match query(q, "track").map(|v| v.split(',').map(|id| id.trim().parse::<u32>()).collect::<Result<Vec<_>, _>>()) {
                    Some(Ok(ids)) if !ids.is_empty() => crate::studio::freeze_many(st, &ids, query(q, "on").is_none_or(|v| v == "on" || v == "true")).and_then(|j| j.map_or(Ok(()), |j| j.wait().map(|_| ()))),
                    _ => Err("freeze needs track=ID[,ID…]&on=on|off".into()),
                },
                "/api/cancel" => {
                    cancel_render(st);
                    Ok(())
                }
                "/api/undo" => undo(st).map(|_| ()).ok_or_else(|| "nothing to undo".to_string()),
                "/api/redo" => redo(st).map(|_| ()).ok_or_else(|| "nothing to redo".to_string()),
                "/api/clip" => clip(st, q),
                "/api/reenable" => {
                    reenable_all(st);
                    Ok(())
                }
                "/api/automation-arm" => {
                    set_auto_arm(st, query(q, "on").is_some_and(|v| v == "on" || v == "true"));
                    Ok(())
                }
                "/api/track" => match query(q, "kind").as_deref() {
                    Some("audio") | None => { new_track(st, Kind::Audio); Ok(()) }
                    Some("midi") => { new_track(st, Kind::Midi); Ok(()) }
                    Some("return") => { new_track(st, Kind::Return); Ok(()) }
                    Some(k) => Err(format!("kind must be audio, midi or return, not `{k}`")),
                },
                "/api/select" | "/api/arm" | "/api/mute" | "/api/delete" | "/api/rename" => {
                    let id: u32 = query(q, "track").and_then(|v| v.parse().ok()).unwrap_or(u32::MAX);
                    match p {
                        "/api/select" => select(st, id),
                        "/api/arm" => toggle_arm(st, id),
                        "/api/mute" => toggle_mute(st, id),
                        "/api/delete" => delete(st, id),
                        _ => rename(st, id, &query(q, "name").unwrap_or_default()),
                    }
                    Ok(())
                }
                _ => Err("no such action".into()),
            };
            match r {
                Ok(()) => ok(state_json(st)),
                Err(e) => ("409 Conflict", "application/json", serde_json::json!({ "error": e }).to_string()),
            }
        }
        _ => ("404 Not Found", "text/plain", "not found".into()),
    };
    let _ = write!(conn, "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}", res.0, res.1, res.2.len(), res.2);
}

/// `/api/clip`: clip=ID&op=move&track=ID&start=BEATS | op=trim&start=&offset=&length=
/// | op=fade&in=&out= | op=split&at=BEATS | op=duplicate | op=crossfade | op=delete
/// | op=pitch&transpose=SEMITONES&detune=CENTS (one not given stays as it is).
fn clip(st: &Shared, q: &str) -> Result<(), String> {
    let id: u32 = query(q, "clip")
        .and_then(|v| v.parse().ok())
        .unwrap_or(u32::MAX);
    if let Some(e) = ["start", "offset", "length", "in", "out", "at"]
        .into_iter()
        .find_map(|k| number::<f64>(q, k).err())
    {
        return Err(e);
    }
    let f = |k: &str| number::<f64>(q, k).ok().flatten();
    match query(q, "op").as_deref() {
        Some("move") => match (query(q, "track").and_then(|v| v.parse().ok()), f("start")) {
            (Some(track), Some(start)) => {
                move_clip(st, id, track, start);
                Ok(())
            }
            _ => Err("move needs track and start".into()),
        },
        Some("trim") => match (f("start"), f("offset"), f("length")) {
            (Some(a), Some(o), Some(l)) => {
                trim_clip(st, id, a, o, l);
                Ok(())
            }
            _ => Err("trim needs start, offset and length".into()),
        },
        Some("fade") => {
            set_fades(st, id, f("in").unwrap_or(0.0), f("out").unwrap_or(0.0));
            Ok(())
        }
        Some("split") => match f("at") {
            Some(at) => {
                split(st, &[id], at);
                Ok(())
            }
            None => Err("split needs at".into()),
        },
        Some("duplicate") => {
            duplicate(st, &[id]);
            Ok(())
        }
        Some("crossfade") => crossfade(st, &[id]),
        Some("delete") => {
            delete_clips(st, &[id]);
            Ok(())
        }
        Some("pitch") => {
            let whole = |k: &str| {
                query(q, k)
                    .map(|v| {
                        v.trim()
                            .parse::<i32>()
                            .map_err(|_| format!("{k} must be a whole number, not `{v}`"))
                    })
                    .transpose()
            };
            let (transpose, detune) = (whole("transpose")?, whole("detune")?);
            if transpose.is_none() && detune.is_none() {
                return Err(
                    "pitch needs transpose (semitones, -48 to 48) and/or detune (cents, -50 to 50)"
                        .into(),
                );
            }
            let s = snapshot(st);
            let c = s
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .find(|c| c.id == id)
                .ok_or("no such clip")?;
            set_pitch(
                st,
                id,
                transpose.unwrap_or(c.transpose),
                detune.unwrap_or(c.detune),
            )
        }
        _ => {
            Err("op must be move, trim, fade, split, duplicate, crossfade, delete or pitch".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_the_query_are_finite_or_refused() {
        assert_eq!(number::<f32>("volume=-6", "volume"), Ok(Some(-6.0)));
        assert_eq!(number::<f32>("pan=0.5", "volume"), Ok(None));
        for bad in ["nan", "inf", "-inf", "NaN", "x"] {
            assert!(
                number::<f64>(&format!("beat={bad}"), "beat").is_err(),
                "{bad}"
            );
        }
        assert_eq!(finite::<f64>("1e3"), Some(1000.0));
    }

    #[test]
    fn the_main_limiter_query_is_on_off_and_a_clamped_finite_ceiling() {
        assert_eq!(
            limiter_query("track=main&limiter=off"),
            Ok((Some(false), None))
        );
        assert_eq!(
            limiter_query("limiter=on&ceiling=-0.3"),
            Ok((Some(true), Some(-0.3)))
        );
        assert_eq!(
            limiter_query("ceiling=-40"),
            Ok((None, Some(-12.0))),
            "clamped to the range"
        );
        assert_eq!(limiter_query("ceiling=6"), Ok((None, Some(0.0))));
        assert!(limiter_query("ceiling=nan").is_err());
        assert!(limiter_query("limiter=maybe").is_err());
        assert_eq!(limiter_query("volume=-3"), Ok((None, None)));
    }

    #[test]
    fn the_clip_pitch_op_sets_transpose_and_detune() {
        use crate::session::{Clip, Track};
        let audio = Clip {
            id: 1,
            name: "Vox".into(),
            file: "vox.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        let mut t = Track::new(1, Kind::Audio, "Vox".into());
        t.clips.push(audio.clone());
        let mut keys = Track::new(2, Kind::Midi, "Keys".into());
        keys.clips.push(Clip {
            id: 2,
            file: String::new(),
            ..audio
        });
        let st = crate::studio::test_shared(vec![t, keys]);
        let pitch = |st: &Shared| {
            let s = snapshot(st);
            let c = &s.tracks[0].clips[0];
            (c.transpose, c.detune)
        };
        clip(&st, "clip=1&op=pitch&transpose=3&detune=-12").unwrap();
        assert_eq!(pitch(&st), (3, -12));
        clip(&st, "clip=1&op=pitch&detune=7").unwrap();
        assert_eq!(
            pitch(&st),
            (3, 7),
            "transpose stays when only detune is given"
        );
        clip(&st, "clip=1&op=pitch&transpose=-60&detune=99").unwrap();
        assert_eq!(pitch(&st), (-48, 50), "clamped to the ranges");
        assert!(clip(&st, "clip=1&op=pitch").is_err());
        assert!(clip(&st, "clip=1&op=pitch&transpose=1.5").is_err());
        assert!(
            clip(&st, "clip=2&op=pitch&transpose=2")
                .unwrap_err()
                .contains("audio"),
            "a MIDI clip has no pitch"
        );
        assert!(clip(&st, "clip=9&op=pitch&transpose=2").is_err());
        clip(&st, "clip=1&op=pitch&transpose=0&detune=0").unwrap();
        assert_eq!(pitch(&st), (0, 0));
        // One gesture: the edits just made are one undo step.
        undo(&st);
        assert_eq!(pitch(&st), (0, 0));
        assert!(
            snapshot(&st).can_undo.is_none(),
            "every pitch edit above was one step"
        );
    }

    #[test]
    fn the_channel_strip_query_edits_only_what_it_names_within_range() {
        let base = crate::channel_strip::Settings::default();
        let s = strip_query(base, "comp=on&threshold=-20&ratio=4&attack=25&release=80").unwrap();
        assert!(s.comp && !s.eq);
        assert_eq!(
            (s.threshold, s.ratio, s.attack_ms, s.release_ms),
            (-20.0, 4.0, 25.0, 80.0)
        );
        assert_eq!(s.bands, base.bands, "bands untouched");
        let s = strip_query(s, "eq=on&bands=2,-2.5,-1.5,0,2,40").unwrap();
        assert_eq!(
            s.bands,
            [2.0, -2.5, -1.5, 0.0, 2.0, 12.0],
            "each band clamped to ±12 dB"
        );
        assert!(s.comp, "earlier fields kept");
        let s = strip_query(s, "ratio=100&threshold=5&attack=0&release=99999").unwrap();
        assert_eq!(
            (s.ratio, s.threshold, s.attack_ms, s.release_ms),
            (20.0, 0.0, 0.5, 1000.0)
        );
        for bad in [
            "bands=1,2,3",
            "bands=1,2,3,4,5,nan",
            "comp=sometimes",
            "ratio=inf",
        ] {
            assert!(strip_query(base, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn decoding_never_splits_a_character() {
        assert_eq!(decode("a%20b+c"), "a b c");
        assert!(
            decode("%a\u{e9}x").ends_with("a\u{e9}x"),
            "no panic, the character kept"
        );
        assert_eq!(decode("%"), "%");
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    #[test]
    #[ignore = "requires the installed Superior Drummer 3 VST3"]
    fn routing_endpoints_set_and_query_six_discrete_inputs() {
        let dir = crate::projects::scratch("api-instrument-routing");
        let st = crate::studio::effects_test::open_studio(&dir);
        let track = new_track(&st, Kind::Midi);
        let catalog = installed(&st);
        let drum = catalog
            .iter()
            .find(|p| p.name == "Superior Drummer 3" && p.format == "VST3")
            .unwrap();
        let uid = add_insert(&st, track, &drum.id).unwrap();
        let source = format!("track={track}&insert={uid}");
        let result = configure_outputs(&st, &format!("{source}&mode=six-drums")).unwrap();
        let ids = result["tracks"].as_array().unwrap();
        assert_eq!(ids.len(), 6);
        let hat = ids[2].as_u64().unwrap();
        let tom = ids[5].as_u64().unwrap();
        let assign = |bus| format!("track={hat}&source={track}&insert={uid}&bus={bus}");
        assert!(configure_input(&st, &assign(5)).is_err());
        assert!(configure_input(&st, &assign(6)).is_err());
        mixer(&st, &format!("track={tom}&input=")).unwrap();
        configure_input(&st, &assign(5)).unwrap();
        let routes = plugin_outputs(&st);
        assert_eq!(routes["sources"][0]["stereo_outputs"], 6);
        assert_eq!(routes["inputs"].as_array().unwrap().len(), 5);
        let r = routes["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["track"] == hat)
            .unwrap();
        assert_eq!(r["plugin_input"]["bus"], 5);
        configure_outputs(&st, &format!("{source}&mode=stereo")).unwrap();
        assert_eq!(plugin_outputs(&st)["inputs"], serde_json::json!([]));
        drop(st);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
