//! The local JSON API on 127.0.0.1: the CLI and agents drive the same
//! session the window shows.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::Instant;

use crate::api_gateway::{self, ApiGateway, GatewayReply, SharedGateway};
use crate::automation::{pan_norm, send_norm, volume_norm, Bp, Param};
use crate::session::{Kind, Monitor, PluginInput};
use crate::studio::*;

/// Claim the studio's port before touching its most recent project or opening an audio device.
/// Port 0 asks the system for a free one ([`announcement`] says which).
pub fn listen(port: u16) -> Result<TcpListener, String> {
    TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("could not listen on 127.0.0.1:{port}: {e}"))
}

/// The API's address on this machine, up to the port.
const LOCAL: &str = "http://127.0.0.1:";
/// What a Bloom prints, on a line of its own, once its API answers: the
/// address follows.
const ANNOUNCEMENT: &str = "Bloom engine API at ";

/// The line that says the API answers at `addr` ([`serve`]'s). With
/// `--port 0` the system picks the port, and this line is how whoever
/// started Bloom learns it ([`announced_port`]).
pub fn announcement(addr: &str) -> String {
    format!("{ANNOUNCEMENT}{addr}")
}

/// The port a starting Bloom has said its API answers at, from what it
/// has printed so far: `None` until that whole line is there. A parent
/// that reads this from its own child's output, and sees the child still
/// running, knows the port is that child's and that it is serving.
pub fn announced_port(printed: &str) -> Option<u16> {
    let whole = &printed[..=printed.rfind('\n')?];
    whole.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix(ANNOUNCEMENT)?
            .strip_prefix(LOCAL)?
            .parse()
            .ok()
    })
}

/// Serve the API in the background on the listener reserved at launch; returns its address.
pub fn serve(st: &Shared, listener: TcpListener) -> Result<String, String> {
    let addr = format!(
        "{LOCAL}{}",
        listener.local_addr().map_err(|e| e.to_string())?.port()
    );
    let api = st.clone();
    let gw: SharedGateway = Default::default();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let Some(guard) = gw.try_acquire_conn() else {
                let busy = GatewayReply::json_error(
                    "429 Too Many Requests",
                    "too many concurrent API connections",
                    Some(1),
                );
                let _ = conn.write_all(&api_gateway::format_http_response(&busy));
                continue;
            };
            let st = api.clone();
            let gw = gw.clone();
            std::thread::spawn(move || {
                let _guard = guard;
                handle(&st, &gw, conn);
            });
        }
    });
    Ok(addr)
}

pub(crate) fn state_json(st: &Shared) -> String {
    let s = snapshot(st);
    let failure = match &s.device_state {
        DeviceState::Failed { reason } => Some(reason),
        DeviceState::Opening | DeviceState::Open { .. } => None,
    };
    serde_json::json!({
        "busy": s.activity.as_str(),
        "position": s.position,
        "device": {
            "state": s.device_state.as_str(),
            // Why it failed, and what to try where the platform has a usual cause.
            "reason": failure.map(DeviceFailure::reason),
            "hint": failure.and_then(|f| f.hint(cfg!(target_os = "macos"))),
            "input": s.device.input, "output": s.device.output,
            "sample_rate": s.device.sample_rate, "buffer_frames": s.device.buffer_frames,
            "input_channels": s.device.input_channels, "output_channels": s.device.output_channels,
            "latency_ms": { "input": s.device.latency_ms.0, "output": s.device.latency_ms.1 },
            "overloads": s.overloads,
        },
        "folder": s.folder,
        "selected": s.selected,
        // Every selected track (⇧/⌘-click, or /api/select?track=1,2).
        "selected_tracks": s.selected_tracks,
        "io": s.io,
        "scan": s.scan,
        "undo": s.can_undo,
        "redo": s.can_redo,
        "transport": s.transport,
        "main_db": s.main_db,
        "knobs": s.knobs,
        "main_limiter": { "on": s.main_strip.limiter, "ceiling_db": s.main_strip.ceiling_db },
        "main_strip": s.main_strip.strip,
        "recording_tracks": s.rec_tracks,
        "tracks": s.tracks,
        // Each loaded insert's reported latency, frames, by insert uid.
        "plugin_latency": s.latency,
        "error": s.error,
        "notices": s.notices,
        // The recording's notice (a take that stopped on its own or was
        // recovered): it stands until dismissed or the next recording.
        "recording_notice": s.take_notice,
        "dirty": s.dirty,
        "recovery": s.recovery,
        // The key and chord track (GET /api/harmony describes it).
        "harmony": s.harmony,
    })
    .to_string()
}

/// Why a request is refused.
#[derive(Debug, PartialEq)]
enum Refusal {
    /// The request is malformed, whatever the session holds: 400.
    Bad(String),
    /// The session cannot do it as it stands: 409.
    Conflict(String),
    /// It was tried and failed (a render that could not finish): 500.
    Failed(String),
}

/// A cancelled render did not happen (409); a failed one failed (500).
impl From<crate::export::RenderError> for Refusal {
    fn from(e: crate::export::RenderError) -> Self {
        match e {
            crate::export::RenderError::Cancelled => Self::Conflict("cancelled".into()),
            crate::export::RenderError::Failed(e) => Self::Failed(e),
        }
    }
}

/// What the studio refuses is a conflict.
impl From<String> for Refusal {
    fn from(e: String) -> Self {
        Self::Conflict(e)
    }
}

impl From<&str> for Refusal {
    fn from(e: &str) -> Self {
        Self::Conflict(e.into())
    }
}

fn bad(e: impl Into<String>) -> Refusal {
    Refusal::Bad(e.into())
}

/// A request's query string. A value that is given and cannot be read is
/// refused (400), never taken as a default.
#[derive(Clone, Copy)]
struct Query<'a>(&'a str);

impl Query<'_> {
    /// `key`'s value, decoded, if it is given.
    fn get(self, key: &str) -> Option<String> {
        self.0.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == key).then(|| decode(v))
        })
    }

    /// `key` as a number, if it is given. NaN and the infinities are
    /// refused: the project file (JSON) cannot hold them, so one would
    /// make the project unopenable.
    fn num<T: std::str::FromStr + Copy + Into<f64>>(self, key: &str) -> Result<Option<T>, Refusal> {
        self.get(key)
            .map(|v| finite(&v).ok_or_else(|| bad(format!("{key} needs a number, not `{v}`"))))
            .transpose()
    }

    /// `key` as a whole number, if it is given.
    fn whole<T: std::str::FromStr>(self, key: &str) -> Result<Option<T>, Refusal> {
        self.get(key)
            .map(|v| {
                v.trim()
                    .parse()
                    .map_err(|_| bad(format!("{key} must be a whole number, not `{v}`")))
            })
            .transpose()
    }

    /// The id `key` must give.
    fn id(self, key: &str) -> Result<u32, Refusal> {
        self.whole(key)?
            .ok_or_else(|| bad(format!("{key} requires an integer ID")))
    }

    /// The comma-separated ids `key` gives (none if it is absent).
    fn ids(self, key: &str) -> Result<Vec<u32>, Refusal> {
        let Some(v) = self.get(key) else {
            return Ok(Vec::new());
        };
        v.split(',')
            .map(|id| id.trim().parse::<u32>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| bad(format!("{key} is ID[,ID…], not `{v}`")))
    }

    /// `key` as a switch, if it is given: on, true or yes; off, false or no.
    fn switch(self, key: &str) -> Result<Option<bool>, Refusal> {
        match self.get(key).as_deref() {
            None => Ok(None),
            Some("on" | "true" | "yes") => Ok(Some(true)),
            Some("off" | "false" | "no") => Ok(Some(false)),
            Some(v) => Err(bad(format!("{key} is on or off, not `{v}`"))),
        }
    }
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

fn configure_outputs(st: &Shared, q: Query<'_>) -> Result<serde_json::Value, Refusal> {
    let source = q.id("track")?;
    let insert = q.id("insert")?;
    match q.get("mode").as_deref() {
        Some("six-drums") => {
            let tracks = setup_drum_outputs(st, source, insert)?;
            Ok(serde_json::json!({ "source": source, "insert": insert, "tracks": tracks }))
        }
        Some("stereo") => {
            restore_stereo_output(st, source, insert)?;
            Ok(serde_json::json!({ "source": source, "insert": insert, "stereo_outputs": 1 }))
        }
        _ => Err(bad("mode must be six-drums or stereo")),
    }
}

fn configure_input(st: &Shared, q: Query<'_>) -> Result<serde_json::Value, Refusal> {
    let target = q.id("track")?;
    let input = match q.get("source").as_deref() {
        Some("none") => None,
        _ => Some(PluginInput {
            track: q.id("source")?,
            insert: q.id("insert")?,
            bus: q
                .whole("bus")?
                .ok_or_else(|| bad("bus requires a zero-based stereo pair index"))?,
        }),
    };
    set_plugin_input(st, target, input)?;
    Ok(serde_json::json!({ "track": target, "plugin_input": input }))
}

fn mixer(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    // send=RETURN_ID:dB, e.g. send=4:-12
    let send = q
        .get("send")
        .map(|v| {
            let (r, db) = v.split_once(':').ok_or_else(|| bad("send=RETURN_ID:dB"))?;
            Ok::<_, Refusal>((
                r.parse::<u32>().map_err(|_| bad("send=RETURN_ID:dB"))?,
                finite::<f32>(db).ok_or_else(|| bad("the send level needs a number"))?,
            ))
        })
        .transpose()?;
    let (vol, pan) = (q.num::<f32>("volume")?, q.num::<f32>("pan")?);
    if q.get("track").as_deref() == Some("main") {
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
    let id = q.id("track")?;
    let (solo, pre) = (q.switch("solo")?, q.switch("pre")?);
    let monitor = match q.get("monitor").as_deref() {
        None => None,
        Some("in") => Some(Monitor::In),
        Some("auto") => Some(Monitor::Auto),
        Some("off") => Some(Monitor::Off),
        Some(v) => return Err(bad(format!("monitor is in, auto or off, not `{v}`"))),
    };
    // Port names; an empty output means Main.
    let (input, output) = (q.get("input"), q.get("output"));
    if let Some(port) = input {
        set_hardware_input(st, id, Some(port).filter(|v| !v.is_empty()))?;
    }
    // The automatable controls move as the window's do: one undo step a run
    // of calls, written as automation while armed and playing, else
    // overriding the envelope.
    let moved = [
        vol.map(|v| (Param::Volume, volume_norm(v))),
        pan.map(|v| (Param::Pan, pan_norm(v))),
        send.map(|(r, db)| (Param::Send(r), send_norm(db))),
    ];
    for (param, norm) in moved.into_iter().flatten() {
        set_param(st, id, param, norm)?;
    }
    edit_track(st, id, |t| {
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
    })?;
    Ok(())
}

/// `limiter=on|off` and `ceiling=dB` (clamped to the accepted range) for the main bus.
fn limiter_query(q: Query<'_>) -> Result<(Option<bool>, Option<f32>), Refusal> {
    let range = crate::channel_strip::CEILING_RANGE;
    let ceiling = q
        .num::<f32>("ceiling")?
        .map(|c| c.clamp(*range.start(), *range.end()));
    Ok((q.switch("limiter")?, ceiling))
}

/// A channel strip with the query's fields applied (each optional; values
/// clamped to what the strip accepts).
fn strip_query(
    mut s: crate::channel_strip::Settings,
    q: Query<'_>,
) -> Result<crate::channel_strip::Settings, Refusal> {
    if let Some(v) = q.switch("eq")? {
        s.eq = v;
    }
    if let Some(v) = q.switch("comp")? {
        s.comp = v;
    }
    if let Some(list) = q.get("bands") {
        let bands: Vec<f32> = list
            .split(',')
            .map(|v| finite::<f32>(v.trim()))
            .collect::<Option<_>>()
            .ok_or_else(|| bad(format!("bands needs six numbers (dB), not `{list}`")))?;
        let bands: [f32; 6] = bands.try_into().map_err(|_| {
            bad(format!(
                "bands needs six numbers (dB at 80, 250, 630, 1600, 4000, 10000 Hz), not `{list}`"
            ))
        })?;
        s.bands = bands.map(|b| b.clamp(-12., 12.));
    }
    if let Some(v) = q.num::<f32>("threshold")? {
        s.threshold = v.clamp(-60., 0.);
    }
    if let Some(v) = q.num::<f32>("ratio")? {
        s.ratio = v.clamp(1., 20.);
    }
    if let Some(v) = q.num::<f32>("attack")? {
        s.attack_ms = v.clamp(0.5, 100.);
    }
    if let Some(v) = q.num::<f32>("release")? {
        s.release_ms = v.clamp(10., 1000.);
    }
    Ok(s)
}

/// POST /api/channel-strip: set a track's (or main's) EQ and compressor.
fn channel_strip(st: &Shared, q: Query<'_>) -> Result<crate::channel_strip::Settings, Refusal> {
    let snap = snapshot(st);
    let (target, current) = match q.get("track").as_deref() {
        Some("main") => (
            crate::channel_strip::ChannelTarget::Main,
            snap.main_strip.strip,
        ),
        Some(v) => {
            let id: u32 = v
                .parse()
                .map_err(|_| bad(format!("track needs a track id or main, not `{v}`")))?;
            let t = snap
                .tracks
                .iter()
                .find(|t| t.id == id)
                .ok_or_else(|| format!("no track {id}"))?;
            (crate::channel_strip::ChannelTarget::Track(id), t.strip)
        }
        None => return Err(bad("channel-strip needs track=ID|main")),
    };
    let next = strip_query(current, q)?;
    if next != current {
        set_strip(st, target, next);
    }
    Ok(next)
}

type ApiRes = (&'static str, &'static str, String);

const HELP_TEXT: &str = "Bloom engine API: GET /api/state, /api/script (JS Scripts API schema), /api/plugin-outputs, /api/devices, /api/plugins, /api/meters; POST /api/script[?dry_run=on&max_steps=N&timeout_ms=N] (body: sandboxed JS or JSON {code, dry_run, args}; exposes daw, Track, Clip, PluginInsert, daw.transport, daw.main, music; atomic single-undo transaction with full rollback on error), /api/plugin-outputs?track=SOURCE&insert=UID&mode=six-drums|stereo, /api/plugin-input?track=TARGET&source=SOURCE&insert=UID&bus=ZERO_BASED (source=none disconnects), /api/tuner, /api/chat?text=MESSAGE (or the message as the body: sends it in the ⌘K chat window as if typed; 202 at once, 409 while a reply runs), /api/record, /api/record/dismiss (puts away state's recording_notice: why a take stopped on its own, or that one was recovered), /api/stop, /api/play, /api/track?kind=audio|midi|return|group, /api/group[?track=ID,ID…] (the tracks, or the selection, into a new group track at the first of them; one undo step; → {group}), /api/ungroup[?track=ID,…] (dissolves the group tracks among them, or the selection; children get their routing from before back; → {tracks}), /api/fold?track=GROUP&on=on|off, /api/mixer?track=ID|main&volume=dB&pan=-1..1&solo=on|off&monitor=in|auto|off&input=PORT&output=PORT|(empty=Main)&send=RETURN:dB&pre=on|off (main also: limiter=on|off&ceiling=dBTP, -12..0), /api/channel-strip?track=ID|main&eq=on|off&bands=dB×6 (80,250,630,1600,4000,10000 Hz)&comp=on|off&threshold=dB&ratio=&attack=ms&release=ms (→ the strip), /api/automation?track=ID&param=volume|pan|send:RETURN|plugin:UID:INDEX&points=beat:value[:curve],…, /api/clip?clip=ID&op=move|trim|fade|split|duplicate|crossfade|delete&…, /api/io (JSON body: ports), /api/scan, /api/insert?track=ID&send=PORT&return=PORT[&latency=FRAMES], /api/plugin?track=ID&add=PLUGIN_ID | uid=ID&op=remove|bypass|preset&index=N | uid=ID&op=param&index=N&value=0..1 | track=ID&print=on|off, /api/midi?track=ID&start=BEATS&beats=BEATS&notes=beat:len:key[:vel[:tuning semitones]],… | clip=ID&notes=…, /api/note-expression?clip=ID&note=INDEX&lane=pitch|timbre|pressure&points=beat:value,… (replaces one note's curve, beats from the note's start; empty points clears it; → the note), /api/capture?kind=ir|device&out=PORT&in=PORT&level=dBFS&name=… (GET for status; op=cancel), /api/undo, /api/redo, /api/reenable, /api/automation-arm?on=on|off, /api/transport?bpm=&num=&den=&grid=&metronome=on|off&loop=on|off&loop_start=BEATS&loop_len=BEATS, /api/start?beat=BEATS, /api/select|arm|mute|delete|rename?track=ID[&name=] (select also takes track=ID,ID… for several; delete takes a group with what is in it), /api/input|output?name=, /api/buffer?frames=N, /api/project/new?template=NAME[&dir=PATH], /api/project/import-dawproject?file=PATH[&into=DIR] (a .dawproject from Bitwig, Studio One…, as a new project under DIR, default ~/Music/Bitdepth, then opened; → {project, report}: what did not map), /api/project/export-dawproject[?file=PATH] (the open project as a .dawproject for Bitwig, Studio One…, with its audio and plugin states inside; default Exports/NAME.dawproject in the project; → {file, report}: what did not map), /api/project/import-als?file=PATH[&into=DIR] (Live 10/11/12; → {project, live_version, report}), /api/project/open?dir=PATH, /api/project/save, /api/project/save-as?dir=PATH, /api/project/collect?dir=PATH, /api/project/template?name=NAME, /api/project/recover?on=yes|no, /api/import?track=ID|new&file=PATH&beat=BEATS (→ {clip}), /api/export?range=song|loop|A:B&main=on|off&stems=on|off&master=on|off&format=24|32f&normalize=none|-1[&folder=PATH] (waits; → {files, loudness}), /api/export-midi[?file=PATH], /api/bounce?track=ID, /api/freeze?track=ID[,ID…]&on=on|off (several freeze in one pass), /api/cancel (stops a render), /api/nam?track=ID|new&model=PATH[&ir=PATH][&stack=on] (Replica plays a .nam/.replica.json; → {track, uid, added}); GET /api/models (amp models with metadata, IRs, folders), GET /api/note-expression?clip=ID&note=INDEX (the clip's INDEXth note in order: beat, len, key, velocity, tuning and its pitch, timbre and pressure curves as [[beat, value], …]), GET /api/plugin?uid=ID (parameters: index, id, name, unit, value 0..1, display; presets); plugin development: GET /api/develop, /api/develop/job?id=N[&from=LINE]; POST /api/develop/build|validate|bench|reload?uid=ID, /api/develop/tools, /api/develop/cancel?id=N, /api/develop/settings?plugins=PATH&framework=PATH&builds=auto|host|local; harmony (the key and chord track; each edit one undo step, answering with the track): GET /api/harmony[?beat=BEATS] (keys and chords with their scales and tones; what holds at beat), GET /api/harmony/parse?name=CHORD|key=KEY, POST /api/harmony (JSON body {keys: [{beat, key}], chords: [{beat, chord}]}, N.C. for no chord: replaces the track), /api/harmony/chord?beat=BEATS&name=CHORD, /api/harmony/key?beat=BEATS&key=KEY (e.g. D minor), /api/harmony/remove?beat=BEATS&what=chord|key, /api/harmony/detect?clip=ID[&grid=BEATS][&apply=yes] (the MIDI clip's key and chords with scores; unresolved spans listed with candidates, never guessed; apply writes them over the clip) (state's plugin_latency: each insert's latency, frames; state's device.state: opening|open|failed, a failure with its reason and hint; state's error: the most severe problem, never a status such as the device opening) Refusals answer {\"error\": …}: 400 for a request that cannot be read (a value given and not understood is never defaulted), 409 for one the session cannot do as it stands.\n";

fn ok_json(body: String) -> ApiRes {
    ("200 OK", "application/json", body)
}

/// A refusal as its status and `{"error": …}`.
fn refused(why: Refusal) -> ApiRes {
    let (status, e) = match why {
        Refusal::Bad(e) => ("400 Bad Request", e),
        Refusal::Conflict(e) => ("409 Conflict", e),
        Refusal::Failed(e) => ("500 Internal Server Error", e),
    };
    (
        status,
        "application/json",
        serde_json::json!({ "error": e }).to_string(),
    )
}

fn answer(res: Result<String, Refusal>) -> ApiRes {
    res.map_or_else(refused, ok_json)
}

fn to_json(v: &impl serde::Serialize) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// A harmony route's answer.
fn harmony_answer(r: Result<serde_json::Value, crate::api_harmony::Refused>) -> ApiRes {
    match r {
        Ok(v) => ok_json(v.to_string()),
        Err(crate::api_harmony::Refused::Bad(e)) => refused(Refusal::Bad(e)),
        Err(crate::api_harmony::Refused::Conflict(e)) => refused(Refusal::Conflict(e)),
    }
}

fn route_get(st: &Shared, path: &str, q: Query<'_>) -> Option<ApiRes> {
    if let Some(r) = crate::api_harmony::get(st, path, &|k| q.get(k)) {
        return Some(harmony_answer(r));
    }
    let r = match path {
        "/" => ("200 OK", "text/plain", HELP_TEXT.into()),
        "/api/script" => ok_json(crate::script::schema_json().to_string()),
        "/api/channel-strip" => ok_json(r#"{"tuner":true}"#.into()),
        "/api/plugin-outputs" => ok_json(plugin_outputs(st).to_string()),
        "/api/state" => ok_json(state_json(st)),
        "/api/knobs" => ok_json(to_json(&crate::studio::knobs(st))),
        "/api/meters" => {
            let m = probe_meters(st);
            let tracks: serde_json::Map<String, serde_json::Value> = m.tracks.iter().map(|(id, p)| (id.to_string(), serde_json::json!(p))).collect();
            ok_json(serde_json::json!({ "main": m.main, "input": m.input, "tracks": tracks }).to_string())
        }
        "/api/ara" => ok_json(crate::studio::ara_status(st)),
        "/api/ui" => ok_json(crate::ui_state::snapshot().to_string()),
        "/api/perf" => ok_json(crate::studio::perf::report(st).to_string()),
        "/api/capture" => ok_json(to_json(&capture_state(st))),
        "/api/frames" => {
            let awake = crate::app::AWAKE.load(std::sync::atomic::Ordering::Relaxed);
            let why: Vec<&str> = crate::app::AwakeReason::ALL.into_iter().filter(|r| awake & r.bit() != 0).map(|r| r.name()).collect();
            ok_json(serde_json::json!({ "frames": crate::app::FRAMES.load(std::sync::atomic::Ordering::Relaxed), "full_rate_because": why }).to_string())
        }
        "/api/plugins" => ok_json(to_json(&installed(st))),
        "/api/plugin" => answer(q.id("uid").and_then(|uid| Ok(to_json(&*plugin_view(st, uid)?)))),
        "/api/note-expression" => answer(note_target(q).and_then(|(clip, note)| Ok(crate::api_notes::get(st, clip, note)?.to_string()))),
        "/api/models" => ok_json(model_listing(st).to_json().to_string()),
        "/api/devices" => match bitdepth_coreaudio::devices() {
            Ok(list) => ok_json(serde_json::Value::Array(list.into_iter().map(|d| serde_json::json!({
                "name": d.name, "uid": d.uid, "inputs": d.input_channels, "outputs": d.output_channels,
                "sample_rate": d.nominal_sample_rate, "default_input": d.is_default_input, "default_output": d.is_default_output,
            })).collect()).to_string()),
            Err(e) => ("500 Error", "text/plain", e.to_string()),
        },
        _ => return None,
    };
    Some(r)
}

fn post_knob(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let thousandths = |k: &str, default: f32| {
        let frac = q.num::<f32>(k)?.unwrap_or(default).clamp(0.0, 1.0);
        Ok::<_, Refusal>((frac * 1000.0).round() as u16)
    };
    let (lo, hi) = (thousandths("lo", 0.0)?, thousandths("hi", 1.0)?);
    let cc = q.whole::<u8>("cc")?.filter(|c| *c < 128);
    let (uid, index, track) = (q.whole("uid")?, q.whole("index")?, q.whole("track")?);
    let knob = |cc, uid, index, fader| {
        let knob = crate::session::Knob {
            cc,
            uid,
            index,
            fader,
            lo,
            hi,
        };
        crate::studio::set_knob_ranged(st, cc, Some(knob))
    };
    match (cc, uid, index, track) {
        (Some(cc), _, _, Some(track)) => knob(cc, track, 0, true)?,
        (Some(cc), Some(uid), Some(index), None) => knob(cc, uid, index, false)?,
        (Some(cc), None, _, None) => crate::studio::set_knob(st, cc, None)?,
        _ => return Err(bad("knob needs cc=0..127 and uid=U&index=I or track=ID (lo/hi optional), or cc alone to clear")),
    }
    Ok(())
}

fn post_transport(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let (bpm, num, den, grid) = (
        q.num("bpm")?,
        q.whole("num")?,
        q.whole("den")?,
        q.whole("grid")?,
    );
    let (metronome, looping) = (q.switch("metronome")?, q.switch("loop")?);
    let (loop_start, loop_len) = (q.num("loop_start")?, q.num("loop_len")?);
    set_transport(st, |t| {
        if let Some(v) = bpm {
            t.tempo = v;
        }
        if let Some(v) = num {
            t.num = v;
        }
        if let Some(v) = den {
            t.den = v;
        }
        if let Some(v) = grid {
            t.grid = v;
        }
        if let Some(on) = metronome {
            t.metronome = on;
        }
        if let Some(on) = looping {
            t.looping = on;
        }
        if let Some(v) = loop_start {
            t.loop_start = v;
        }
        if let Some(v) = loop_len {
            t.loop_len = v;
        }
    })?;
    Ok(())
}

fn post_plugin(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let (track, uid, print) = (q.whole("track")?, q.whole("uid")?, q.switch("print")?);
    match (track, q.get("add"), uid, q.get("op").as_deref(), print) {
        (Some(t), Some(id), ..) => {
            add_insert(st, t, &id)?;
        }
        (Some(t), None, _, _, Some(print)) => set_print(st, t, print)?,
        (_, _, Some(uid), Some("remove"), _) => remove_insert(st, uid),
        (_, _, Some(uid), Some("bypass"), _) => toggle_bypass(st, uid),
        (_, _, Some(uid), Some("param"), _) => match (q.whole("index")?, q.num("value")?) {
            (Some(index), Some(v)) => set_plugin_param(st, uid, index, v)?,
            _ => return Err(bad("op=param needs index=N&value=0..1")),
        },
        (_, _, Some(uid), Some("preset"), _) => {
            apply_plugin_preset(st, uid, q.whole("index")?.unwrap_or(0));
        }
        _ => return Err(bad("track=ID&add=PLUGIN_ID, uid=ID&op=remove|bypass|preset[&index=N], uid=ID&op=param&index=N&value=0..1, or track=ID&print=on|off")),
    }
    Ok(())
}

/// A note as `beat:len:key[:velocity[:tuning]]`: velocity 0..1 (0.8 if
/// left out), tuning in semitones from the key (MIDI 2.0's pitch, 0 if
/// left out). Strings without the tuning read as before.
fn note(text: &str) -> Result<crate::session::Note, Refusal> {
    let refuse = || {
        bad(format!(
            "bad note {text:?}: beat:len:key[:velocity[:tuning]]"
        ))
    };
    let fields: Vec<&str> = text.split(':').collect();
    let number = |i: usize| {
        let field = fields.get(i).map(|s| finite::<f64>(s).ok_or_else(refuse));
        field.transpose()
    };
    let key = fields.get(2).and_then(|s| s.parse::<u8>().ok());
    match (number(0)?, number(1)?, key, fields.len()) {
        (Some(beat), Some(len), Some(key), 3..=5) => Ok(crate::session::Note {
            beat,
            len,
            key,
            velocity: number(3)?.unwrap_or(0.8) as f32,
            tuning: number(4)?.unwrap_or(0.0) as f32,
            ..Default::default()
        }),
        _ => Err(refuse()),
    }
}

/// `clip=ID&note=INDEX`: a note of a MIDI clip, by its place in the clip.
fn note_target(q: Query<'_>) -> Result<(u32, usize), Refusal> {
    Ok((q.id("clip")?, q.id("note")? as usize))
}

/// `POST /api/note-expression`: one note's curve replaced (see
/// `api_notes`); answers the note as `GET` does.
fn post_note_expression(st: &Shared, q: Query<'_>) -> Result<String, Refusal> {
    let (clip, note) = note_target(q)?;
    let lane = q.get("lane").unwrap_or_default();
    let kind = crate::note_expr::NoteExprKind::parse(&lane).ok_or_else(|| {
        bad(format!(
            "lane must be pitch, timbre or pressure, not `{lane}`"
        ))
    })?;
    let points =
        crate::api_notes::parse_points(&q.get("points").unwrap_or_default()).map_err(bad)?;
    crate::studio::set_note_expression(st, clip, note, kind, points)?;
    Ok(crate::api_notes::get(st, clip, note)?.to_string())
}

fn post_midi(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let notes = q
        .get("notes")
        .unwrap_or_default()
        .split(',')
        .filter(|x| !x.is_empty())
        .map(note)
        .collect::<Result<Vec<_>, _>>()?;
    match (q.whole("clip")?, q.whole("track")?) {
        (Some(clip), _) => set_notes(st, clip, notes, None)?,
        (None, Some(track)) => {
            let (start, beats) = (
                q.num("start")?.unwrap_or(0.0),
                q.num("beats")?.unwrap_or(4.0),
            );
            add_midi_clip(st, track, start, beats, notes)?;
        }
        _ => return Err(bad("track=ID&start=&beats=[&notes=] or clip=ID&notes=")),
    }
    Ok(())
}

fn post_automation(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let id = q.id("track")?;
    let param = match q.get("param").as_deref() {
        Some("volume") => Param::Volume,
        Some("pan") => Param::Pan,
        Some(p) if p.starts_with("plugin:") => p[7..]
            .split_once(':')
            .and_then(|(u, i)| {
                Some(Param::Plugin {
                    insert: u.parse().ok()?,
                    index: i.parse().ok()?,
                })
            })
            .ok_or_else(|| bad("plugin:UID:INDEX"))?,
        Some(p) if p.starts_with("send:") => {
            Param::Send(p[5..].parse().map_err(|_| bad("send:RETURN_ID"))?)
        }
        _ => {
            return Err(bad(
                "param must be volume, pan, send:RETURN_ID or plugin:UID:INDEX",
            ))
        }
    };
    let points: Vec<Bp> = q
        .get("points")
        .unwrap_or_default()
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let f: Vec<&str> = p.split(':').collect();
            let n = |i: usize| {
                f.get(i)
                    .map(|v| finite::<f64>(v).ok_or_else(|| bad(format!("bad point `{p}`"))))
                    .transpose()
            };
            let need = || bad("point needs beat:value");
            Ok::<_, Refusal>(Bp {
                beat: n(0)?.ok_or_else(need)?,
                value: n(1)?.ok_or_else(need)? as f32,
                curve: n(2)?.unwrap_or(0.0) as f32,
            })
        })
        .collect::<Result<_, _>>()?;
    set_envelope(st, id, param, points, None)?;
    Ok(())
}

fn post_action(st: &Shared, path: &str, q: Query<'_>, body: &[u8]) -> Result<(), Refusal> {
    let needs = |key: &str, what: &str| q.get(key).ok_or_else(|| bad(what));
    match path {
        "/api/input" => set_input(st, q.get("name").filter(|s| !s.is_empty()))?,
        "/api/output" => set_output(st, q.get("name").filter(|s| !s.is_empty()))?,
        "/api/low-latency" => {
            let on = q.switch("on")?;
            crate::studio::set_low_latency(
                st,
                on.ok_or_else(|| bad("low-latency needs on=on|off"))?,
            )?
        }
        "/api/buffer" => {
            let frames = q.whole("frames")?;
            set_buffer(st, frames.ok_or_else(|| bad("frames needs a number"))?)?
        }
        "/api/record" => start_record(st)?,
        "/api/record/dismiss" => crate::studio::dismiss_take_notice(st),
        "/api/ui" => {
            let c = needs(
                "do",
                "ui needs do=mixer|effects|devices|clip|expand:UID|shrink",
            )?;
            crate::ui_state::command(c.parse().map_err(bad)?);
        }
        "/api/play" => start_play(st)?,
        "/api/stop" => stop(st),
        "/api/start" => {
            let beat = q.num("beat")?;
            set_start(st, beat.ok_or_else(|| bad("start needs beat=BEATS"))?)
        }
        "/api/transport" => post_transport(st, q)?,
        "/api/project/new" => request(
            st,
            Op::New(
                q.get("template").unwrap_or_else(|| "Default".into()),
                q.get("dir").filter(|d| !d.is_empty()).map(Into::into),
            ),
        )?,
        "/api/project/open" => request(st, Op::Open(needs("dir", "open needs dir=PATH")?.into()))?,
        "/api/project/save" => request(st, Op::Save)?,
        "/api/project/save-as" => request(
            st,
            Op::SaveAs(needs("dir", "save-as needs dir=PATH")?.into()),
        )?,
        "/api/project/template" => request(
            st,
            Op::SaveTemplate(needs("name", "template needs name=NAME")?),
        )?,
        "/api/project/recover" => {
            let on = q.switch("on")?;
            request(
                st,
                Op::Recover(on.ok_or_else(|| bad("recover needs on=yes|no"))?),
            )?
        }
        "/api/mixer" => mixer(st, q)?,
        "/api/io" => {
            let io = serde_json::from_slice::<crate::prefs::IoSetup>(body);
            set_io(st, io.map_err(|e| bad(format!("the I/O setup JSON: {e}")))?)?
        }
        "/api/scan" => start_scan(st)?,
        "/api/insert" => {
            let (id, latency) = (q.id("track")?, q.whole("latency")?.unwrap_or(0));
            let insert =
                q.get("send")
                    .filter(|s| !s.is_empty())
                    .map(|send| crate::session::HwInsert {
                        send,
                        ret: q.get("return").unwrap_or_default(),
                        latency,
                    });
            set_insert(st, id, insert)?
        }
        "/api/plugin" => post_plugin(st, q)?,
        "/api/capture" if q.get("op").as_deref() == Some("cancel") => cancel_capture(st),
        "/api/capture" => {
            let kind = match q.get("kind").as_deref() {
                Some("ir") => CaptureKind::Ir,
                Some("device") | None => CaptureKind::Device,
                Some(k) => return Err(bad(format!("kind is ir or device, not `{k}`"))),
            };
            start_capture(
                st,
                kind,
                &q.get("out").unwrap_or_default(),
                &q.get("in").unwrap_or_default(),
                q.num("level")?.unwrap_or(-18.0),
                &q.get("name").unwrap_or_default(),
            )?
        }
        "/api/midi" => post_midi(st, q)?,
        "/api/automation" => post_automation(st, q)?,
        "/api/bounce" => {
            bounce(st, q.id("track")?)?.wait()?;
        }
        "/api/freeze" => {
            let ids = q.ids("track")?;
            if ids.is_empty() {
                return Err(bad("freeze needs track=ID[,ID…]&on=on|off"));
            }
            let on = q.switch("on")?.unwrap_or(true);
            if let Some(job) = crate::studio::freeze_many(st, &ids, on)? {
                job.wait()?;
            }
        }
        "/api/cancel" => cancel_render(st),
        "/api/undo" => {
            undo(st).ok_or("nothing to undo")?;
        }
        "/api/redo" => {
            redo(st).ok_or("nothing to redo")?;
        }
        "/api/clip" => clip(st, q)?,
        "/api/reenable" => reenable_all(st),
        "/api/automation-arm" => {
            let on = q.switch("on")?;
            set_auto_arm(st, on.ok_or_else(|| bad("automation-arm needs on=on|off"))?)
        }
        "/api/track" => {
            let kind = match q.get("kind").as_deref() {
                Some("audio") | None => Kind::Audio,
                Some("midi") => Kind::Midi,
                Some("return") => Kind::Return,
                Some("group") => Kind::Group,
                Some(k) => {
                    return Err(bad(format!(
                        "kind must be audio, midi, return or group, not `{k}`"
                    )))
                }
            };
            new_track(st, kind);
        }
        "/api/select" if q.get("track").is_some_and(|t| t.contains(',')) => {
            crate::studio::select_tracks(st, &q.ids("track")?)?;
        }
        "/api/fold" => {
            let on = q.switch("on")?.unwrap_or(true);
            crate::studio::set_folded(st, q.id("track")?, on)?;
        }
        "/api/select" | "/api/arm" | "/api/mute" | "/api/delete" | "/api/rename" => {
            let id = q.id("track")?;
            match path {
                "/api/select" => select(st, id),
                "/api/arm" => toggle_arm(st, id)?,
                "/api/mute" => toggle_mute(st, id)?,
                "/api/delete" => delete(st, id),
                _ => rename(st, id, &q.get("name").unwrap_or_default())?,
            }
        }
        _ => return Err(bad("no such action")),
    }
    Ok(())
}

/// What a POST answers with (JSON), or why it is refused.
fn post_json(st: &Shared, path: &str, q: Query<'_>, body: &[u8]) -> Result<String, Refusal> {
    let track_or_new = || match q.get("track").as_deref() {
        None | Some("new") => Ok(None),
        Some(t) => t
            .parse::<u32>()
            .map(Some)
            .map_err(|_| bad(format!("track must be an id or `new`, not `{t}`"))),
    };
    Ok(match path {
        "/api/channel-strip" => to_json(&channel_strip(st, q)?),
        "/api/plugin-outputs" => configure_outputs(st, q)?.to_string(),
        "/api/plugin-input" => configure_input(st, q)?.to_string(),
        "/api/project/import-als" => {
            let file = q
                .get("file")
                .ok_or_else(|| bad("import-als needs file=PATH"))?;
            let path = std::path::PathBuf::from(&file);
            let bytes = std::fs::read(&path)
                .map_err(|error| bad(format!("could not read {}: {error}", path.display())))?;
            let live = crate::projects::als::read(&bytes)
                .map_err(|error| bad(format!("{}: {error}", path.display())))?;
            let projects_root = q
                .get("into")
                .filter(|dir| !dir.is_empty())
                .map_or_else(crate::projects::root, std::path::PathBuf::from);
            let catalog = crate::studio::catalog(st);
            let (project, imported) = crate::projects::als::write_project_with_catalog(
                &live,
                &path,
                &projects_root,
                &catalog,
            )
            .map_err(Refusal::Failed)?;
            crate::studio::request(st, crate::studio::Op::Open(project.clone()))
                .map_err(Refusal::Failed)?;
            serde_json::json!({"project": project, "live_version": live.live_version, "report": imported.report}).to_string()
        }
        "/api/project/import-dawproject" => {
            let file = q
                .get("file")
                .ok_or_else(|| bad("import-dawproject needs file=PATH"))?;
            let root = q
                .get("into")
                .filter(|d| !d.is_empty())
                .map_or_else(crate::projects::root, std::path::PathBuf::from);
            let (project, mapped) = crate::dawproject::import::write_project(
                std::path::Path::new(&file),
                &root,
                &catalog(st),
                import_rate(st),
            )
            .map_err(bad)?;
            request(st, Op::Open(project.clone()))?;
            serde_json::json!({ "project": project, "report": mapped.report.items }).to_string()
        }
        "/api/project/export-dawproject" => {
            let file = q
                .get("file")
                .filter(|p| !p.is_empty())
                .map(std::path::PathBuf::from);
            let (file, report) = crate::studio::export_dawproject(st, file)?;
            serde_json::json!({ "file": file, "report": report.items }).to_string()
        }
        "/api/import" => {
            let (track, beat) = (track_or_new()?, q.num("beat")?.unwrap_or(0.0));
            let file = q.get("file").ok_or_else(|| bad("import needs file=PATH"))?;
            let clip = import(st, std::path::Path::new(&file), track, beat)?;
            serde_json::json!({ "clip": clip }).to_string()
        }
        "/api/note-expression" => post_note_expression(st, q)?,
        "/api/group" => {
            let group = crate::studio::group_tracks(st, &q.ids("track")?)?;
            serde_json::json!({ "group": group }).to_string()
        }
        "/api/ungroup" => {
            let tracks = crate::studio::ungroup_tracks(st, &q.ids("track")?)?;
            serde_json::json!({ "tracks": tracks }).to_string()
        }
        "/api/knob" => {
            post_knob(st, q)?;
            to_json(&crate::studio::knobs(st))
        }
        "/api/perf" => {
            crate::studio::perf::reset(st);
            "{}".into()
        }
        "/api/nam" => {
            let target = track_or_new()?.map_or(AmpTarget::NewTrack, AmpTarget::Track);
            let (model, ir) = (
                q.get("model").filter(|m| !m.is_empty()),
                q.get("ir").filter(|i| !i.is_empty()),
            );
            to_json(&play_amp(
                st,
                target,
                model.as_deref().map(std::path::Path::new),
                ir.as_deref().map(std::path::Path::new),
                q.switch("stack")?.unwrap_or(false),
            )?)
        }
        "/api/export" => {
            let options = crate::export::Options::parse(&|k| q.get(k)).map_err(Refusal::Bad)?;
            crate::export::outcome_json(&export(st, options)?.wait()?).to_string()
        }
        "/api/export-midi" => {
            let file = q
                .get("file")
                .filter(|p| !p.is_empty())
                .map(std::path::PathBuf::from);
            let (file, report) = crate::studio::export_midi(st, file)?;
            serde_json::json!({"file": file, "tracks": report.tracks, "notes": report.notes,
                "dropped_expression": report.dropped_expression})
            .to_string()
        }
        _ => {
            post_action(st, path, q, body)?;
            state_json(st)
        }
    })
}

fn route_post(st: &Shared, path: &str, q: Query<'_>, body: &[u8]) -> ApiRes {
    if path == "/api/project/collect" {
        return match q.get("dir").filter(|p| !p.is_empty()) {
            Some(dir) => crate::studio::collect_as(st, dir.into())
                .map(|report| {
                    ok_json(
                        serde_json::json!({
                            "folder": report.folder,
                            "copied": report.copied,
                            "missing": report.missing,
                        })
                        .to_string(),
                    )
                })
                .unwrap_or_else(|e| ("409 Conflict", "text/plain", e)),
            None => (
                "400 Bad Request",
                "text/plain",
                "collect needs dir=PATH".into(),
            ),
        };
    }
    if path == "/api/chat" {
        return crate::chat::endpoint::post(st, q.get("text"), body);
    }
    if path == "/api/script" {
        return match crate::script::ScriptRequest::from_http(body, &|k| q.get(k))
            .and_then(|req| crate::script::run(st, req))
        {
            Ok(out) => ok_json(to_json(&out)),
            Err(err) => (
                "409 Conflict",
                "application/json",
                err.to_api_json().to_string(),
            ),
        };
    }
    if let Some(r) = crate::api_harmony::post(st, path, &|k| q.get(k), body) {
        return harmony_answer(r);
    }
    if path != "/api/tuner" {
        return answer(post_json(st, path, q, body));
    }
    match selected_tuner(st) {
        Ok(target) => {
            let track = match target {
                crate::channel_strip::ChannelTarget::Main => serde_json::json!("main"),
                crate::channel_strip::ChannelTarget::Track(id) => serde_json::json!(id),
            };
            ok_json(serde_json::json!({"open": true, "track": track}).to_string())
        }
        Err(e) => ("409 Conflict", "text/plain", e),
    }
}

/// Whether a request comes from a program on this machine and not from a
/// web page: a browser names the page in `Origin` on every request that can
/// change anything, and a page that points its own name at 127.0.0.1 (DNS
/// rebinding) still sends that name as `Host`.
#[cfg(test)]
fn local_caller(origin: bool, host: Option<&str>) -> bool {
    let named_local = host.is_none_or(|h| {
        let name = h.rsplit_once(':').map_or(h, |(name, _port)| name);
        matches!(name, "127.0.0.1" | "localhost")
    });
    !origin && named_local
}

fn handle(st: &Shared, gw: &ApiGateway, mut conn: TcpStream) {
    let _ = conn.set_read_timeout(Some(api_gateway::SOCKET_TIMEOUT));
    let _ = conn.set_write_timeout(Some(api_gateway::SOCKET_TIMEOUT));
    let peer_ip = conn.peer_addr().ok().map(|a| a.ip());
    let now = Instant::now();
    let reply = match api_gateway::parse_http_request(&mut conn) {
        Ok(req) => {
            api_gateway::process_request(gw, peer_ip, &req, now, |m, t, b| dispatch(st, m, t, b))
        }
        Err(err) => {
            let actor = ApiGateway::actor_key(peer_ip, None);
            gw.record_strike(&actor, 3, "malformed-or-oversized-http", now);
            err
        }
    };
    let _ = conn.write_all(&api_gateway::format_http_response(&reply));
}

pub(crate) fn dispatch(st: &Shared, method: &str, target: &str, body: &[u8]) -> ApiRes {
    let (path, raw_q) = target.split_once('?').unwrap_or((target, ""));
    let q = Query(raw_q);
    if path.starts_with("/api/develop") {
        crate::develop::api::route(st, method, path, &|k| q.get(k))
    } else if method == "GET" {
        route_get(st, path, q).unwrap_or(("404 Not Found", "text/plain", "not found".into()))
    } else if method == "POST" {
        route_post(st, path, q, body)
    } else {
        ("404 Not Found", "text/plain", "not found".into())
    }
}

/// `/api/clip`: clip=ID&op=move&track=ID&start=BEATS | op=trim&start=&offset=&length=
/// | op=fade&in=&out= | op=split&at=BEATS | op=duplicate | op=crossfade | op=delete
/// | op=pitch&transpose=SEMITONES&detune=CENTS (one not given stays as it is).
fn clip(st: &Shared, q: Query<'_>) -> Result<(), Refusal> {
    let id = q.id("clip")?;
    match q.get("op").as_deref() {
        Some("move") => {
            let (Some(track), Some(start)) = (q.whole("track")?, q.num("start")?) else {
                return Err(bad("move needs track and start"));
            };
            move_clip(st, id, track, start)
        }
        Some("trim") => {
            let (Some(start), Some(offset), Some(length)) =
                (q.num("start")?, q.num("offset")?, q.num("length")?)
            else {
                return Err(bad("trim needs start, offset and length"));
            };
            trim_clip(st, id, start, offset, length)
        }
        Some("fade") => set_fades(
            st,
            id,
            q.num("in")?.unwrap_or(0.0),
            q.num("out")?.unwrap_or(0.0),
        ),
        Some("split") => {
            let at = q.num("at")?;
            split(st, &[id], at.ok_or_else(|| bad("split needs at"))?)
        }
        Some("duplicate") => {
            duplicate(st, &[id]);
        }
        Some("crossfade") => crossfade(st, &[id])?,
        Some("delete") => delete_clips(st, &[id]),
        Some("pitch") => {
            let (transpose, detune) = (q.whole::<i32>("transpose")?, q.whole::<i32>("detune")?);
            if transpose.is_none() && detune.is_none() {
                return Err(bad(
                    "pitch needs transpose (semitones, -48 to 48) and/or detune (cents, -50 to 50)",
                ));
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
            )?
        }
        _ => {
            return Err(bad(
                "op must be move, trim, fade, split, duplicate, crossfade, delete or pitch",
            ))
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_reads_the_port_from_the_whole_announcement_line_only() {
        let listener = listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 0, "port 0 asks the system for a free one");
        let line = announcement(&format!("{LOCAL}{port}"));
        assert_eq!(line, format!("Bloom engine API at http://127.0.0.1:{port}"));
        let printed = format!("installed 3 Bitdepth plugins\n{line}");
        assert_eq!(
            announced_port(&printed),
            None,
            "the line is still being written"
        );
        assert_eq!(announced_port(&format!("{printed}\n")), Some(port));
        assert_eq!(announced_port(&format!("{printed}\r\nmore")), Some(port));
        assert_eq!(announced_port(""), None);
        assert_eq!(
            announced_port("Bloom engine API at http://127.0.0.1:x\n"),
            None
        );
        assert_eq!(
            announced_port("error: could not listen on 127.0.0.1:7350\n"),
            None
        );
    }

    #[test]
    fn a_web_page_is_not_a_local_caller() {
        // curl, the MCP server, the CLI: no Origin, Host is this machine.
        assert!(local_caller(false, Some("127.0.0.1:7878")));
        assert!(local_caller(false, Some("localhost:7878")));
        assert!(local_caller(false, None));
        // A page in a browser, wherever it is served from.
        assert!(!local_caller(true, Some("127.0.0.1:7878")));
        // A page whose name resolves to this machine.
        assert!(!local_caller(false, Some("evil.example:7878")));
        assert!(!local_caller(false, Some("127.0.0.1.evil.example")));
    }

    #[test]
    fn numbers_from_the_query_are_finite_or_refused() {
        assert_eq!(Query("volume=-6").num::<f32>("volume"), Ok(Some(-6.0)));
        assert_eq!(Query("pan=0.5").num::<f32>("volume"), Ok(None));
        for bad in ["nan", "inf", "-inf", "NaN", "x", ""] {
            let q = format!("beat={bad}");
            assert!(
                matches!(Query(&q).num::<f64>("beat"), Err(Refusal::Bad(_))),
                "{bad}"
            );
        }
        assert_eq!(finite::<f64>("1e3"), Some(1000.0));
    }

    /// One vocabulary for every on/off value: `metronome=yes` used to turn
    /// the metronome off, and `solo=maybe` was off with a 200.
    #[test]
    fn a_switch_is_on_or_off_and_anything_else_is_refused() {
        let q = Query("a=on&b=true&c=yes&d=off&e=false&f=no&g=maybe&h=&i=ON");
        for on in ["a", "b", "c"] {
            assert_eq!(q.switch(on), Ok(Some(true)), "{on}");
        }
        for off in ["d", "e", "f"] {
            assert_eq!(q.switch(off), Ok(Some(false)), "{off}");
        }
        assert_eq!(q.switch("not-given"), Ok(None));
        for neither in ["g", "h", "i"] {
            assert!(
                matches!(q.switch(neither), Err(Refusal::Bad(_))),
                "{neither}"
            );
        }
    }

    #[test]
    fn whole_numbers_and_ids_are_read_or_refused() {
        let q = Query("track=7&half=4.5&word=abc&below=-3&none=");
        assert_eq!(q.id("track"), Ok(7));
        assert_eq!(q.whole::<i32>("below"), Ok(Some(-3)));
        assert_eq!(q.whole::<u32>("not-given"), Ok(None));
        for bad in ["half", "word", "below", "none"] {
            assert!(matches!(q.whole::<u32>(bad), Err(Refusal::Bad(_))), "{bad}");
            assert!(matches!(q.id(bad), Err(Refusal::Bad(_))), "{bad}");
        }
        assert!(matches!(q.id("not-given"), Err(Refusal::Bad(_))));
    }

    #[test]
    fn a_refusal_is_400_when_the_request_is_malformed_and_409_when_the_session_refuses() {
        assert_eq!(refused(bad("x needs a number")).0, "400 Bad Request");
        assert_eq!(refused("no track 9".into()).0, "409 Conflict");
        assert_eq!(refused(bad("why")).2, r#"{"error":"why"}"#);
    }

    #[test]
    fn the_als_import_route_rejects_an_unsupported_set_before_creating_a_project() {
        let root = crate::projects::scratch("api-als-invalid");
        let set = root.join("Bad.als");
        let projects = root.join("Projects");
        std::fs::write(
            &set,
            b"<Ableton MajorVersion=\"99\" MinorVersion=\"12\"><LiveSet/></Ableton>",
        )
        .unwrap();
        let st = crate::studio::test_shared(Vec::new());
        let target = format!(
            "/api/project/import-als?file={}&into={}",
            set.display(),
            projects.display()
        );
        let (status, _, body) = dispatch(&st, "POST", &target, &[]);
        assert_eq!(status, "400 Bad Request");
        assert!(body.contains("unsupported Ableton XML major version 99"));
        assert!(!projects.exists());
    }

    #[test]
    fn the_dawproject_import_route_refuses_a_file_that_is_not_one_before_making_a_project() {
        let root = crate::projects::scratch("api-dawproject-invalid");
        let file = root.join("Song.dawproject");
        std::fs::write(&file, b"not a zip").unwrap();
        let projects = root.join("Projects");
        let st = crate::studio::test_shared(Vec::new());
        let target = format!(
            "/api/project/import-dawproject?file={}&into={}",
            file.display(),
            projects.display()
        );
        let (status, _, body) = dispatch(&st, "POST", &target, &[]);
        assert_eq!(status, "400 Bad Request", "{body}");
        assert!(body.contains("Song.dawproject"), "{body}");
        assert!(!projects.exists());
    }

    #[test]
    fn the_dawproject_export_route_writes_the_open_project_and_says_what_did_not_map() {
        let root = crate::projects::scratch("api-dawproject-export");
        let st = crate::studio::test_shared(Vec::new());
        let (status, _, body) = dispatch(&st, "POST", "/api/track?kind=midi", &[]);
        assert_eq!(status, "200 OK", "{body}");
        let file = root.join("Out").join("Song.dawproject");
        let target = format!("/api/project/export-dawproject?file={}", file.display());
        let (status, _, body) = dispatch(&st, "POST", &target, &[]);
        assert_eq!(status, "200 OK", "{body}");
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(answer["file"], file.display().to_string());
        assert!(answer["report"].is_array(), "{body}");
        let document = crate::dawproject::read(&file).unwrap();
        let xml = String::from_utf8(document.project_xml).unwrap();
        assert!(xml.contains(r#"contentType="notes""#), "{xml}");
    }

    #[test]
    fn the_main_limiter_query_is_on_off_and_a_clamped_finite_ceiling() {
        assert_eq!(
            limiter_query(Query("track=main&limiter=off")),
            Ok((Some(false), None))
        );
        assert_eq!(
            limiter_query(Query("limiter=on&ceiling=-0.3")),
            Ok((Some(true), Some(-0.3)))
        );
        assert_eq!(
            limiter_query(Query("ceiling=-40")),
            Ok((None, Some(-12.0))),
            "clamped to the range"
        );
        assert_eq!(limiter_query(Query("ceiling=6")), Ok((None, Some(0.0))));
        assert!(limiter_query(Query("ceiling=nan")).is_err());
        assert!(limiter_query(Query("limiter=maybe")).is_err());
        assert_eq!(limiter_query(Query("volume=-3")), Ok((None, None)));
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
            gain_db: 0.0,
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
        clip(&st, Query("clip=1&op=pitch&transpose=3&detune=-12")).unwrap();
        assert_eq!(pitch(&st), (3, -12));
        clip(&st, Query("clip=1&op=pitch&detune=7")).unwrap();
        assert_eq!(
            pitch(&st),
            (3, 7),
            "transpose stays when only detune is given"
        );
        clip(&st, Query("clip=1&op=pitch&transpose=-60&detune=99")).unwrap();
        assert_eq!(pitch(&st), (-48, 50), "clamped to the ranges");
        assert!(clip(&st, Query("clip=1&op=pitch")).is_err());
        assert!(clip(&st, Query("clip=1&op=pitch&transpose=1.5")).is_err());
        assert!(
            matches!(
                clip(&st, Query("clip=2&op=pitch&transpose=2")),
                Err(Refusal::Conflict(e)) if e.contains("audio")
            ),
            "a MIDI clip has no pitch"
        );
        assert!(clip(&st, Query("clip=9&op=pitch&transpose=2")).is_err());
        clip(&st, Query("clip=1&op=pitch&transpose=0&detune=0")).unwrap();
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
        let s = strip_query(
            base,
            Query("comp=on&threshold=-20&ratio=4&attack=25&release=80"),
        )
        .unwrap();
        assert!(s.comp && !s.eq);
        assert_eq!(
            (s.threshold, s.ratio, s.attack_ms, s.release_ms),
            (-20.0, 4.0, 25.0, 80.0)
        );
        assert_eq!(s.bands, base.bands, "bands untouched");
        let s = strip_query(s, Query("eq=on&bands=2,-2.5,-1.5,0,2,40")).unwrap();
        assert_eq!(
            s.bands,
            [2.0, -2.5, -1.5, 0.0, 2.0, 12.0],
            "each band clamped to ±12 dB"
        );
        assert!(s.comp, "earlier fields kept");
        let s = strip_query(s, Query("ratio=100&threshold=5&attack=0&release=99999")).unwrap();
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
            assert!(strip_query(base, Query(bad)).is_err(), "{bad}");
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

    #[test]
    fn notes_without_a_tuning_read_as_before_and_a_fifth_field_is_the_tuning() {
        let old = note("1.5:0.5:64:0.25").unwrap();
        assert_eq!(old, crate::session::Note::new(1.5, 0.5, 64, 0.25));
        assert_eq!(note("0:1:60").unwrap().velocity, 0.8);
        let tuned = note("2:1:62:1:-0.5").unwrap();
        assert_eq!((tuned.velocity, tuned.tuning), (1.0, -0.5));
        for refused in ["0:1:60:0.8:x", "0:1:60:0.8:0:9", "0:1:300", "0:1:60:loud"] {
            assert!(matches!(note(refused), Err(Refusal::Bad(_))), "{refused}");
        }
    }

    #[test]
    fn note_expression_is_replaced_and_read_over_the_api() {
        let st = crate::studio::test_shared(vec![crate::session::Track::new(
            1,
            crate::session::Kind::Midi,
            "Keys".into(),
        )]);
        let notes = vec![crate::session::Note::new(0.0, 1.0, 60, 0.8)];
        let clip = crate::studio::add_midi_clip(&st, 1, 0.0, 4.0, notes).unwrap();
        let q = format!("clip={clip}&note=0&lane=timbre&points=0:0.25,0.5:0.75");
        let got: serde_json::Value =
            serde_json::from_str(&post_note_expression(&st, Query(&q)).unwrap()).unwrap();
        assert_eq!(got["timbre"], serde_json::json!([[0.0, 0.25], [0.5, 0.75]]));
        let read = route_get(
            &st,
            "/api/note-expression",
            Query(&format!("clip={clip}&note=0")),
        );
        assert_eq!(read.map(|r| r.0), Some("200 OK"));
        let lane = format!("clip={clip}&note=0&lane=vibrato");
        assert!(matches!(
            post_note_expression(&st, Query(&lane)),
            Err(Refusal::Bad(_))
        ));
        let missing = format!("clip={clip}&note=9&lane=pitch");
        assert!(matches!(
            post_note_expression(&st, Query(&missing)),
            Err(Refusal::Conflict(_))
        ));
    }
}

#[cfg(test)]
#[path = "api_edits_test.rs"]
mod edit_tests;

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
        let result = configure_outputs(&st, Query(&format!("{source}&mode=six-drums"))).unwrap();
        let ids = result["tracks"].as_array().unwrap();
        assert_eq!(ids.len(), 6);
        let hat = ids[2].as_u64().unwrap();
        let tom = ids[5].as_u64().unwrap();
        let assign = |bus| format!("track={hat}&source={track}&insert={uid}&bus={bus}");
        assert!(configure_input(&st, Query(&assign(5))).is_err());
        assert!(configure_input(&st, Query(&assign(6))).is_err());
        mixer(&st, Query(&format!("track={tom}&input="))).unwrap();
        configure_input(&st, Query(&assign(5))).unwrap();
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
        configure_outputs(&st, Query(&format!("{source}&mode=stereo"))).unwrap();
        assert_eq!(plugin_outputs(&st)["inputs"], serde_json::json!([]));
        drop(st);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
