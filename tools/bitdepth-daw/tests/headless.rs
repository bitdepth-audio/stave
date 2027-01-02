//! Bloom end to end, as a person's session, on every platform: the
//! `bitdepth` binary runs headless with no audio device and is driven
//! through its local API. A project is made, given tracks, a MIDI clip and
//! imported audio, saved, and the process killed; a second run reopens it
//! and renders it offline to a WAV that must be the right length and hold
//! the imported tone at its level. A stave plugin (Tilt, built beside this
//! test) is installed into the user's VST3 and CLAP folders the way each
//! platform lays them out, found by the scan, inserted, and must change
//! the render by exactly what its Output parameter says, before and after
//! a save and reopen.
//!
//! Nothing here touches the real user's folders: each Bloom gets a home,
//! settings and plugin folders under a scratch directory through the
//! environment variables the platform reads.
//!
//! The plugins a shipped Bloom carries (`src/bundled_plugins.rs`) are
//! installed into those folders at launch, scanned, and two of them
//! inserted and rendered through.
//!
//! `BLOOM_BIN` runs the same session against another binary (a packaged
//! build, with the plugins it ships): `BLOOM_BIN=dist/Bloom/Bloom.exe
//! cargo nextest run -p bitdepth-daw --test headless`.

#[path = "../../../crates/bitdepth-editor/tests/support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

const RATE: u32 = 48_000;
/// The imported tone: a sine this loud, this long.
const TONE_DB: f64 = -12.0;
const TONE_SECONDS: f64 = 1.0;

fn bloom_bin() -> PathBuf {
    std::env::var_os("BLOOM_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_bitdepth")),
        PathBuf::from,
    )
}

/// A fresh folder for one test, with a space and a non-ASCII letter in its path.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bloom é2e {}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The real path (macOS's temp folder is a symlink), without the
    // `\\?\` prefix Windows' canonical form carries.
    let real = dir.canonicalize().unwrap();
    match real.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => real,
    }
}

/// Percent-encode a query value.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The user's folders a Bloom under test sees, all inside `root`.
struct User {
    root: PathBuf,
}

impl User {
    fn new(root: &Path) -> User {
        let user = User {
            root: root.to_path_buf(),
        };
        for dir in [user.home(), user.settings_base(), user.local()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        user
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// `%APPDATA%` or `$XDG_CONFIG_HOME` (unused on macOS).
    fn settings_base(&self) -> PathBuf {
        self.root.join("config")
    }

    /// `%LOCALAPPDATA%` (Windows only).
    fn local(&self) -> PathBuf {
        self.root.join("local")
    }

    /// Where Bloom keeps settings for this user when no `--profile` says otherwise.
    fn settings(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home().join("Library/Application Support/Bitdepth")
        } else if cfg!(windows) {
            self.settings_base().join("Bitdepth")
        } else {
            self.settings_base().join("bitdepth")
        }
    }

    /// The user's VST3 and CLAP folders.
    fn plugin_folders(&self) -> (PathBuf, PathBuf) {
        if cfg!(target_os = "macos") {
            let base = self.home().join("Library/Audio/Plug-Ins");
            (base.join("VST3"), base.join("CLAP"))
        } else if cfg!(windows) {
            let base = self.local().join("Programs").join("Common");
            (base.join("VST3"), base.join("CLAP"))
        } else {
            (self.home().join(".vst3"), self.home().join(".clap"))
        }
    }

    /// Point `cmd` at these folders; `HOME` is not a Windows variable
    /// (an SSH session sets one, a desktop session does not).
    fn apply(&self, cmd: &mut Command) {
        if cfg!(windows) {
            cmd.env_remove("HOME")
                .env("USERPROFILE", self.home())
                .env("APPDATA", self.settings_base())
                .env("LOCALAPPDATA", self.local());
        } else {
            cmd.env("HOME", self.home())
                .env("XDG_CONFIG_HOME", self.settings_base());
        }
    }
}

/// A running headless Bloom; killed when dropped.
struct Bloom {
    child: RefCell<Child>,
    port: u16,
    log: PathBuf,
}

impl Bloom {
    /// Start `bitdepth open --headless --no-audio` with `extra` flags, in
    /// working directory `cwd`, on a port the system picks, and wait for
    /// it to say its API answers there. The port is read from this
    /// child's own output, so it is this child's and no other Bloom's.
    fn start(user: &User, cwd: &Path, extra: &[(&str, &Path)]) -> Bloom {
        Bloom::start_program(&bloom_bin(), user, cwd, extra)
    }

    /// [`Bloom::start`] with the program at `bin`.
    fn start_program(bin: &Path, user: &User, cwd: &Path, extra: &[(&str, &Path)]) -> Bloom {
        static STARTED: AtomicU32 = AtomicU32::new(0);
        let log = cwd.join(format!(
            "bloom-{}.log",
            STARTED.fetch_add(1, Ordering::Relaxed)
        ));
        let out = std::fs::File::create(&log).unwrap();
        let mut cmd = Command::new(bin);
        cmd.args(["open", "--headless", "--no-audio", "--port", "0"]);
        for (flag, value) in extra {
            cmd.arg(flag).arg(value);
        }
        user.apply(&mut cmd);
        let mut child = cmd
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap_or_else(|e| panic!("could not start {}: {e}", bin.display()));
        let said = || std::fs::read_to_string(&log).unwrap_or_default();
        let began = Instant::now();
        let port = loop {
            // A child that is gone answers nothing, whatever it printed.
            if let Some(status) = child.try_wait().unwrap() {
                panic!("Bloom exited while starting ({status}): {}", said());
            }
            if let Some(port) = bitdepth_daw::api::announced_port(&said()) {
                break port;
            }
            if began.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                panic!("Bloom did not say its API answers within 120 s: {}", said());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let bloom = Bloom {
            child: RefCell::new(child),
            port,
            log,
        };
        // The device opens on its own thread after the API answers. A test
        // reads Bloom once it is open; until then the state says opening,
        // which is not an error.
        let began = Instant::now();
        loop {
            let state = bloom.state();
            match state["device"]["state"].as_str() {
                Some("open") => break,
                Some("opening") => assert_eq!(
                    state["error"],
                    Value::Null,
                    "an opening device is a state, not an error"
                ),
                _ => panic!("Bloom's audio device: {}", state["device"]),
            }
            if began.elapsed() > Duration::from_secs(60) {
                panic!(
                    "Bloom's audio device did not open within 60 s: {}",
                    bloom.log()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bloom
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// One request; `None` when it got no answer. A Bloom that has
    /// exited no longer holds its port, so nothing answering there is it.
    fn request(&self, method: &str, target: &str) -> Option<(u16, String)> {
        if let Some(status) = self.child.borrow_mut().try_wait().unwrap() {
            panic!(
                "Bloom exited ({status}) before {method} {target}: {}",
                self.log()
            );
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut conn = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
        conn.set_read_timeout(Some(Duration::from_secs(300)))
            .unwrap();
        let head = format!(
            "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            self.port
        );
        conn.write_all(head.as_bytes()).ok()?;
        let mut raw = Vec::new();
        conn.read_to_end(&mut raw).ok()?;
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text.split_once("\r\n\r\n")?;
        let status = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((status, body.to_string()))
    }

    fn json(&self, method: &str, target: &str) -> Value {
        let (status, body) = self
            .request(method, target)
            .unwrap_or_else(|| panic!("{method} {target}: no answer; Bloom said: {}", self.log()));
        assert_eq!(status, 200, "{method} {target} answered {status}: {body}");
        serde_json::from_str(&body)
            .unwrap_or_else(|e| panic!("{method} {target}: not JSON ({e}): {body}"))
    }

    /// A POST that must succeed; what it answered.
    fn post(&self, target: &str) -> Value {
        self.json("POST", target)
    }

    fn state(&self) -> Value {
        self.json("GET", "/api/state")
    }

    /// Render beats `0:4` (2 s at 120 BPM) of Main into `folder`; the samples, interleaved stereo.
    fn render(&self, folder: &Path) -> Vec<f32> {
        let target = format!(
            "/api/export?range=0:4&main=on&stems=off&format=32f&folder={}",
            enc(folder.to_str().unwrap())
        );
        // An edit to the plugins reaches the engine at the main thread's
        // next poll; until then a render is refused and says to try again.
        let began = Instant::now();
        let out: Value = loop {
            let (status, body) = self
                .request("POST", &target)
                .unwrap_or_else(|| panic!("the export got no answer; Bloom said: {}", self.log()));
            if status == 409
                && body.contains("still loading")
                && began.elapsed() < Duration::from_secs(10)
            {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            assert_eq!(status, 200, "the export answered {status}: {body}");
            break serde_json::from_str(&body).unwrap();
        };
        let file = PathBuf::from(out["files"][0].as_str().expect("an exported file"));
        assert!(
            file.starts_with(folder),
            "{} is not in {}",
            file.display(),
            folder.display()
        );
        let mut reader = std::io::BufReader::new(std::fs::File::open(&file).unwrap());
        let header = stave_wav::Header::read(&mut reader).unwrap();
        assert_eq!(
            (
                header.format.channels,
                header.format.rate,
                header.format.sample
            ),
            (2, RATE, stave_wav::Sample::F32)
        );
        let channels = header.read_range(&mut reader, 0, usize::MAX).unwrap();
        let (left, right) = (&channels[0], &channels[1]);
        let samples: Vec<f32> = left.iter().zip(right).flat_map(|(&l, &r)| [l, r]).collect();
        assert_eq!(
            samples.len(),
            2 * 2 * RATE as usize,
            "4 beats at 120 BPM are 2 s of stereo"
        );
        samples
    }

    /// Stop it the way a crash or a forced quit does.
    fn kill(self) {
        let mut child = self.child.borrow_mut();
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

impl Drop for Bloom {
    fn drop(&mut self) {
        let child = self.child.get_mut();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// A stereo 16-bit WAV of the tone (220 Hz).
fn write_tone(path: &Path) {
    let amp = 10f64.powf(TONE_DB / 20.0);
    let tone: Vec<f32> = (0..(TONE_SECONDS * f64::from(RATE)) as u32)
        .map(|i| {
            ((f64::from(i) / f64::from(RATE) * 220.0 * std::f64::consts::TAU).sin() * amp) as f32
        })
        .collect();
    let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    stave_wav::write(&mut file, RATE, stave_wav::Sample::I16, &[&tone, &tone]).unwrap();
}

/// RMS level of the interleaved stereo `samples` between two times, dBFS.
fn level_db(samples: &[f32], from: f64, to: f64) -> f64 {
    let at = |t: f64| (t * f64::from(RATE)) as usize * 2;
    let part = &samples[at(from)..at(to)];
    let mean = part.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / part.len() as f64;
    10.0 * mean.max(1e-20).log10()
}

/// The tone's RMS level: a sine's is 3.01 dB under its peak.
const TONE_RMS_DB: f64 = TONE_DB - 3.0103;

/// Tracks of `state` as `(kind, name, clips)`.
fn tracks(state: &Value) -> Vec<(String, String, usize)> {
    state["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["kind"].as_str().unwrap().to_string(),
                t["name"].as_str().unwrap().to_string(),
                t["clips"].as_array().unwrap().len(),
            )
        })
        .collect()
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Make the session every test starts from in a new project: an audio
/// track playing the tone from beat 0, and a MIDI track with a clip.
/// Returns the audio track's id.
fn build_session(bloom: &Bloom, work: &Path) -> u64 {
    let tone = work.join("tone é.wav");
    write_tone(&tone);
    bloom.post("/api/transport?metronome=off&loop=off&bpm=120");
    let audio = bloom.post("/api/track?kind=audio")["selected"]
        .as_u64()
        .unwrap();
    bloom.post(&format!("/api/rename?track={audio}&name=Tone"));
    let clip = bloom.post(&format!(
        "/api/import?track={audio}&file={}&beat=0",
        enc(tone.to_str().unwrap())
    ));
    assert!(clip["clip"].is_u64(), "{clip}");
    let midi = bloom.post("/api/track?kind=midi")["selected"]
        .as_u64()
        .unwrap();
    bloom.post(&format!(
        "/api/midi?track={midi}&start=0&beats=4&notes=0:1:60:0.8,1:1:64,2:1:67"
    ));
    audio
}

#[test]
fn a_project_is_built_saved_reopened_after_a_kill_and_rendered() {
    let work = scratch("session");
    let user = User::new(&work);
    let (profile, project) = (work.join("profile"), work.join("My Söng"));
    let flags: [(&str, &Path); 2] = [("--profile", &profile), ("--project", &project)];

    let bloom = Bloom::start(&user, &work, &flags);
    let first = bloom.state();
    assert_eq!(
        Path::new(first["folder"].as_str().unwrap()),
        project,
        "the project opened is the one asked for"
    );
    build_session(&bloom, &work);
    let saved = bloom.post("/api/project/save");
    assert_eq!(saved["dirty"], false);
    assert_eq!(saved["error"], Value::Null);
    let built = tracks(&saved);
    assert!(
        built.contains(&("audio".into(), "Tone".into(), 1))
            && built
                .iter()
                .any(|(kind, _, clips)| kind == "midi" && *clips == 1),
        "{built:?}"
    );
    // A second save replaces the file the first one wrote (the rename over an existing file).
    bloom.post("/api/transport?bpm=120");
    bloom.post("/api/project/save");
    let names = files_in(&project);
    assert!(
        names.contains(&"session.json".to_string())
            && names.contains(&"Backup".to_string())
            && names.contains(&"Samples".to_string()),
        "{names:?}"
    );
    assert!(
        names.iter().all(|n| !n.ends_with(".tmp")),
        "a save left its temporary file: {names:?}"
    );
    bloom.kill();

    let bloom = Bloom::start(&user, &work, &flags);
    let reopened = bloom.state();
    assert_eq!(tracks(&reopened), built, "the project reopens as saved");
    assert_eq!(reopened["error"], Value::Null);
    let samples = bloom.render(&work.join("Exports"));
    let tone = level_db(&samples, 0.1, 0.9);
    assert!(
        (tone - TONE_RMS_DB).abs() < 0.2,
        "the tone renders at {tone:.2} dBFS RMS, imported at {TONE_RMS_DB:.2}"
    );
    let after = level_db(&samples, 1.2, 2.0);
    assert!(
        after < -100.0,
        "after the clip ends the render is silent, not {after:.1} dBFS"
    );
    // The settings went where --profile said, and nowhere else.
    assert!(
        profile.join("prefs.json").is_file(),
        "{:?}",
        files_in(&profile)
    );
    assert!(
        !user.settings().exists(),
        "--profile was given, yet {} was written",
        user.settings().display()
    );
}

#[test]
fn settings_and_projects_go_to_the_users_folders() {
    let work = scratch("folders");
    let user = User::new(&work);
    let cwd = work.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let bloom = Bloom::start(&user, &cwd, &[]);
    let state = bloom.state();
    assert_eq!(
        Path::new(state["folder"].as_str().unwrap()),
        user.home().join("Music").join("Bitdepth").join("Untitled"),
        "a first launch opens Untitled in the user's Music folder"
    );
    bloom.post("/api/track?kind=audio");
    bloom.post("/api/project/save");
    assert!(
        user.settings().join("prefs.json").is_file(),
        "no prefs.json in {}: {:?}",
        user.settings().display(),
        files_in(&work)
    );
    bloom.kill();
    // Nothing was written relative to where Bloom was started.
    assert_eq!(
        files_in(&cwd)
            .into_iter()
            .filter(|n| !n.ends_with(".log"))
            .collect::<Vec<_>>(),
        Vec::<String>::new()
    );
}

#[test]
fn an_installed_plugin_is_scanned_inserted_and_heard_in_both_formats() {
    let work = scratch("plugins");
    let user = User::new(&work);
    let (vst3, clap) = user.plugin_folders();
    // A packaged Bloom also installs the plugins it ships into these
    // folders: Tilt is found by where it was put.
    let tilt = support::tilt::install(&vst3, &clap);
    let (profile, project) = (work.join("profile"), work.join("Plugged"));
    let flags: [(&str, &Path); 2] = [("--profile", &profile), ("--project", &project)];

    let bloom = Bloom::start(&user, &work, &flags);
    let track = build_session(&bloom, &work);
    let dry = level_db(&bloom.render(&work.join("Dry")), 0.1, 0.9);
    assert!((dry - TONE_RMS_DB).abs() < 0.2, "dry: {dry:.2} dBFS");

    let installed = bloom.json("GET", "/api/plugins");
    let id_of = |format: &str, folder: &Path| -> String {
        installed
            .as_array()
            .unwrap()
            .iter()
            .find(|p| {
                p["format"] == format && Path::new(p["id"].as_str().unwrap()).starts_with(folder)
            })
            .unwrap_or_else(|| {
                panic!(
                    "the scan found no {format} in {}: {installed}",
                    folder.display()
                )
            })["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // Each format in turn: Output at a quarter of its -24..24 dB range is -12 dB.
    let mut uids = Vec::new();
    for (format, folder) in [("VST3", &tilt.vst3), ("CLAP", &tilt.clap)] {
        let state = bloom.post(&format!(
            "/api/plugin?track={track}&add={}",
            enc(&id_of(format, folder))
        ));
        assert_eq!(state["error"], Value::Null, "{format}");
        let insert = state["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == track)
            .unwrap()["inserts"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        let uid = insert["uid"].as_u64().unwrap();
        let view = bloom.json("GET", &format!("/api/plugin?uid={uid}"));
        let output = view["params"]
            .as_array()
            .unwrap_or_else(|| panic!("{format}: no parameters in {view}"))
            .iter()
            .position(|p| p["name"] == "Output")
            .unwrap_or_else(|| panic!("{format}: no Output parameter in {view}"));
        bloom.post(&format!(
            "/api/plugin?uid={uid}&op=param&index={output}&value=0.25"
        ));
        // The change lands at the main thread's next poll; a reading asked
        // for now is taken after it.
        let set = bloom.json("GET", &format!("/api/plugin?uid={uid}"))["params"][output]["value"]
            .as_f64()
            .unwrap();
        assert!((set - 0.25).abs() < 1e-3, "{format}: Output reads {set}");
        let wet = level_db(&bloom.render(&work.join(format)), 0.3, 0.9);
        assert!(
            (wet - (dry - 12.0)).abs() < 0.3,
            "{format}: Output at -12 dB renders {wet:.2} dBFS from {dry:.2}"
        );
        bloom.post(&format!("/api/plugin?uid={uid}&op=bypass"));
        uids.push(uid);
    }
    // Both back in: -24 dB, and the same after a save, a kill and a reopen.
    for uid in &uids {
        bloom.post(&format!("/api/plugin?uid={uid}&op=bypass"));
    }
    let both = level_db(&bloom.render(&work.join("Both")), 0.3, 0.9);
    assert!((both - (dry - 24.0)).abs() < 0.5, "both: {both:.2} dBFS");
    bloom.post("/api/project/save");
    bloom.kill();

    let bloom = Bloom::start(&user, &work, &flags);
    assert_eq!(bloom.state()["error"], Value::Null);
    let again = level_db(&bloom.render(&work.join("Reopened")), 0.3, 0.9);
    assert!(
        (again - both).abs() < 0.1,
        "the reopened project renders {again:.2} dBFS, saved at {both:.2}"
    );
}

/// A shipped Bloom (the one `BLOOM_BIN` names, else this build laid out
/// as one with Tilt as its plugins) installs the plugins it carries into
/// the user's folders at launch, finds them in its scan and hosts them;
/// a second launch finds them current and copies nothing.
#[test]
fn the_plugins_bloom_ships_are_installed_found_and_hosted() {
    let work = scratch("shipped");
    let program = match std::env::var_os("BLOOM_BIN") {
        Some(bin) => PathBuf::from(bin),
        None => {
            let exe = if cfg!(target_os = "macos") {
                work.join("Bloom.app/Contents/MacOS/Bloom")
            } else {
                work.join("Bloom")
                    .join(format!("Bloom{}", std::env::consts::EXE_SUFFIX))
            };
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::copy(env!("CARGO_BIN_EXE_bitdepth"), &exe).unwrap();
            let shipped = bitdepth_daw::bundled_plugins::shipped_beside(&exe).unwrap();
            support::tilt::install(&shipped.join("VST3"), &shipped.join("CLAP"));
            exe
        }
    };
    let shipped = bitdepth_daw::bundled_plugins::shipped_beside(&program).unwrap();
    let mut carried = Vec::new();
    for kind in ["VST3", "CLAP"] {
        for name in files_in(&shipped.join(kind)) {
            carried.push((kind, name));
        }
    }
    assert!(
        carried.len() >= 2,
        "{} ships {} plugins: {carried:?}",
        program.display(),
        carried.len()
    );

    let user = User::new(&work);
    let (vst3, clap) = user.plugin_folders();
    let folder = |kind: &str| if kind == "VST3" { &vst3 } else { &clap };
    let (profile, project) = (work.join("profile"), work.join("Shipped"));
    let flags: [(&str, &Path); 2] = [("--profile", &profile), ("--project", &project)];
    let bloom = Bloom::start_program(&program, &user, &work, &flags);
    assert!(
        bloom
            .log()
            .contains(&format!("installed {} Bitdepth plugins", carried.len())),
        "{}",
        bloom.log()
    );
    let installed = bloom.json("GET", "/api/plugins");
    // Each is installed in its format's folder and found by the scan,
    // which lists a Bitdepth plugin once (as its VST3).
    let stem = |p: &Path| p.file_stem().unwrap().to_string_lossy().into_owned();
    let found: Vec<(String, String, bool)> = installed
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| {
            let id = Path::new(p["id"].as_str().unwrap());
            id.starts_with(&vst3) || id.starts_with(&clap)
        })
        .map(|p| {
            (
                p["format"].as_str().unwrap().to_string(),
                p["id"].as_str().unwrap().to_string(),
                p["instrument"] == true,
            )
        })
        .collect();
    for (kind, name) in &carried {
        let at = folder(kind).join(name);
        assert!(
            at.exists(),
            "{name} was not installed into {}",
            folder(kind).display()
        );
        assert!(
            found.iter().any(|(_, id, _)| Path::new(id)
                .ancestors()
                .any(|a| a.extension().is_some() && stem(a) == stem(&at))),
            "the scan found no {} among {installed}",
            stem(&at)
        );
    }

    // Two of them inserted on the tone's track and rendered through.
    let track = build_session(&bloom, &work);
    let effects: Vec<_> = found
        .iter()
        .filter(|(_, _, instrument)| !instrument)
        .take(2)
        .collect();
    assert_eq!(effects.len(), 2, "two effects among {found:?}");
    for (kind, id, _) in &effects {
        let state = bloom.post(&format!("/api/plugin?track={track}&add={}", enc(id)));
        assert_eq!(state["error"], Value::Null, "{kind} {id}");
    }
    let inserts = bloom.state()["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == track)
        .unwrap()["inserts"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(inserts, 2, "{}", bloom.log());
    let out = bloom.render(&work.join("Through"));
    assert!(
        out.iter().all(|s| s.is_finite()),
        "the render holds a NaN or infinity"
    );
    bloom.kill();

    let bloom = Bloom::start_program(&program, &user, &work, &flags);
    assert_eq!(bloom.state()["error"], Value::Null);
    assert!(
        !bloom.log().contains("Bitdepth plugins"),
        "a second launch copied again: {}",
        bloom.log()
    );
}

/// The golden render of DAWproject interchange: a session with a group, a
/// return fed by a send, fader, pan, a faded clip and volume automation
/// renders the same after Export DAWproject and Import DAWproject, to a
/// residual below −90 dBFS peak.
#[test]
fn a_project_exported_as_dawproject_and_imported_again_renders_the_same() {
    let work = scratch("dawproject");
    let user = User::new(&work);
    let (profile, project) = (work.join("profile"), work.join("Song"));
    let flags: [(&str, &Path); 2] = [("--profile", &profile), ("--project", &project)];
    let bloom = Bloom::start(&user, &work, &flags);
    let audio = build_session(&bloom, &work);
    let ret = bloom.post("/api/track?kind=return")["selected"]
        .as_u64()
        .unwrap();
    bloom.post(&format!(
        "/api/mixer?track={audio}&volume=-4&pan=-0.3&send={ret}:-6"
    ));
    bloom.post(&format!("/api/mixer?track={ret}&volume=-3"));
    bloom.post(&format!(
        "/api/automation?track={audio}&param=volume&points=0:0.9,1:0.7,1:0.8,3:0.95"
    ));
    let state = bloom.state();
    let clip = state["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_u64() == Some(audio))
        .and_then(|t| t["clips"][0]["id"].as_u64())
        .expect("the tone's clip");
    bloom.post(&format!("/api/clip?clip={clip}&op=fade&in=0.05&out=0.2"));
    let group = bloom.post(&format!("/api/group?track={audio}"))["group"]
        .as_u64()
        .unwrap();
    bloom.post(&format!("/api/mixer?track={group}&volume=-2"));
    let built = tracks(&bloom.post("/api/project/save"));
    let before = bloom.render(&work.join("Before"));

    let file = work.join("Shared").join("Song.dawproject");
    let exported = bloom.post(&format!(
        "/api/project/export-dawproject?file={}",
        enc(file.to_str().unwrap())
    ));
    assert_eq!(exported["report"], Value::Array(Vec::new()), "{exported}");
    let imported = bloom.post(&format!(
        "/api/project/import-dawproject?file={}&into={}",
        enc(file.to_str().unwrap()),
        enc(work.join("Projects").to_str().unwrap())
    ));
    let opened = bloom.state();
    assert_eq!(
        Path::new(opened["folder"].as_str().unwrap()),
        Path::new(imported["project"].as_str().unwrap()),
        "{imported}"
    );
    assert_eq!(tracks(&opened), built, "{imported}");
    let after = bloom.render(&work.join("After"));
    let heard = level_db(&before, 0.1, 0.9);
    assert!(heard > -40.0, "the session is heard: {heard:.1} dBFS");
    let residual = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    let residual_db = 20.0 * f64::from(residual).max(1e-12).log10();
    assert!(
        residual_db <= -90.0,
        "the round trip changed the render: residual {residual_db:.1} dBFS peak"
    );
}

/// Automation of an installed plugin's parameter survives Export
/// DAWproject and Import DAWproject: it goes out by the plugin's own
/// parameter id, comes back waiting on the insert by that id, and is
/// placed on its lane when Tilt opens, so the imported project renders as
/// the original did. From 0.1 s: a freshly opened Tilt glides Output from
/// the value its saved state holds to where the lane starts, which differs
/// for the first ~50 ms (a plain save and reopen does the same).
#[test]
fn plugin_automation_survives_dawproject_export_and_import() {
    let work = scratch("dawproject-plugin");
    let user = User::new(&work);
    let (vst3, clap) = user.plugin_folders();
    let tilt = support::tilt::install(&vst3, &clap);
    let (profile, project) = (work.join("profile"), work.join("Song"));
    let flags: [(&str, &Path); 2] = [("--profile", &profile), ("--project", &project)];
    let bloom = Bloom::start(&user, &work, &flags);
    let track = build_session(&bloom, &work);
    let installed = bloom.json("GET", "/api/plugins");
    let id = installed
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["format"] == "VST3" && Path::new(p["id"].as_str().unwrap()).starts_with(&tilt.vst3)
        })
        .unwrap_or_else(|| panic!("the scan found no Tilt VST3: {installed}"))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let state = bloom.post(&format!("/api/plugin?track={track}&add={}", enc(&id)));
    assert_eq!(state["error"], Value::Null, "{state}");
    let uid = state["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == track)
        .unwrap()["inserts"][0]["uid"]
        .as_u64()
        .unwrap();
    let view = bloom.json("GET", &format!("/api/plugin?uid={uid}"));
    let output = view["params"]
        .as_array()
        .unwrap_or_else(|| panic!("no parameters in {view}"))
        .iter()
        .position(|p| p["name"] == "Output")
        .unwrap_or_else(|| panic!("no Output parameter in {view}"));
    // Output dips from 0 dB to -12 dB in the tone's first beat.
    let automated = bloom.post(&format!(
        "/api/automation?track={track}&param=plugin:{uid}:{output}&points=0:0.5,0.5:0.25,1:0.5"
    ));
    assert_eq!(automated["error"], Value::Null, "{automated}");
    bloom.post("/api/project/save");
    let before = bloom.render(&work.join("Before"));
    let (dip, after_dip) = (level_db(&before, 0.22, 0.28), level_db(&before, 0.7, 0.9));
    assert!(
        dip < after_dip - 6.0,
        "the automation is heard: {dip:.1} in the dip, {after_dip:.1} dBFS after it"
    );

    let file = work.join("Shared").join("Song.dawproject");
    let exported = bloom.post(&format!(
        "/api/project/export-dawproject?file={}",
        enc(file.to_str().unwrap())
    ));
    // Tilt's catalog id is its bundle, so it goes out by name; its
    // automation goes out by its parameter id.
    let lines = exported["report"].as_array().unwrap();
    assert!(
        !lines
            .iter()
            .any(|l| l.as_str().unwrap().contains("automation")),
        "{exported}"
    );
    let imported = bloom.post(&format!(
        "/api/project/import-dawproject?file={}&into={}",
        enc(file.to_str().unwrap()),
        enc(work.join("Projects").to_str().unwrap())
    ));
    let opened = bloom.state();
    assert_eq!(
        Path::new(opened["folder"].as_str().unwrap()),
        Path::new(imported["project"].as_str().unwrap()),
        "{imported}"
    );
    let after = bloom.render(&work.join("After"));
    let from = (0.1 * f64::from(RATE)) as usize * 2;
    let residual = before[from..]
        .iter()
        .zip(&after[from..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    let residual_db = 20.0 * f64::from(residual).max(1e-12).log10();
    assert!(
        residual_db <= -90.0,
        "the round trip changed the render: residual {residual_db:.1} dBFS peak ({imported})"
    );
}
