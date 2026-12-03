//! stave-play: the windowed host — play a plugin, hear it, watch it.
//! All hosting and measurement lives in the `stave_host` library; this
//! binary is the GUI (eframe) around it.

mod analysis;
mod app;
mod audio;
mod characterise;
mod debug_log;
mod errors;
mod project;
mod samples;
mod synth;
mod views;
mod voicing;

use std::path::PathBuf;

use stave_host::config::{HostConfig, SampleRate};

const USAGE: &str = "stave-play [PLUGIN.vst3] [--sample-rate HZ] [--block-size N] \
                     [--set NAME=VALUE ...] \
                     [--view VIEW] [--theme system|dark|light] [--ui ITEM,ITEM] \
                     [--window WxH] [--command ID[=ARG] ...] [--screenshot PATH [--note PITCH] [--editor-only]] \
                     [--face-trace PATH]
       stave-play --compare CANDIDATE --compare CANDIDATE ... [--material MATERIAL] \
                     [--trim DB] [--abx-trials N] [--voicing-dir DIR]
       stave-play --verify-blessed RECORD_OR_DIR [--tolerance-db DB]
       stave-play --null CANDIDATE REFERENCE [--material MATERIAL] [--trim DB] \
                     [--residual OUT.wav]
       stave-play --characterise CANDIDATE --characterise CANDIDATE ... \
                     [--rates HZ,HZ] [--tier t0|t1] [--process-block N] [--report PATH]
       stave-play --list-material [--export-material DIR]

A CANDIDATE is dry, PLUGIN.vst3, au:NAME (an Audio Unit, macOS), stage:NAME,
wav:FILE or blessed:RECORD, then ;name=value settings, ;preset=NAME,
;label=TEXT or ;ref (quote it). --characterise measures each plugin or
stage candidate as a black box (DSP.md R17-R19) and prints them side by
side (default rates 44100,48000, tier t1, process block 64).
--null nulls CANDIDATE against REFERENCE (another model, or a capture
as wav:FILE) on the material, level- and latency-aligned, and prints the
residual's NMR verdict (DSP.md R16, G5); --residual writes the residual
to listen to. Exit status 0 inaudible, 1 audible, 2 an error. To hear it
and ABX the pair, open Listen (the Voicing view) with --compare A --compare 'B;ref'
(the Null test mode).
VIEW is a view (Plugin, Voicing, Response, Profiles, Spectrum, Spectrogram,
Scope, Meters, Phase, CPU, Validate, Telemetry, Log) or a mode (Play, Listen,
Measure, Validate, Debug). --ui opens or closes regions at start (library,
inspector, panel, each with no- to close; keyboard, samples, palette, focus),
so --screenshot can capture any state. In the app, Cmd+Shift+P (or Cmd+K)
lists every command; --command runs one at start, by id (tool:ID runs a
command of the shared registry, as `stave ID` would, on the loaded plugin).
MATERIAL is a built-in name, role:NAME[#N] (item N of a reference-corpus
role from the sample library, DSP.md R22; see --list-material) or a WAV
path.";

fn main() -> std::process::ExitCode {
    let launch = match parse(std::env::args().skip(1)) {
        Ok(Some(l)) => l,
        Ok(None) => {
            println!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("stave-play: {e}\n{USAGE}");
            return std::process::ExitCode::from(2);
        }
    };
    if launch.list_material {
        for b in voicing::BUILTINS {
            println!("{:<14} {}", b.name, b.about);
        }
        list_roles();
    }
    if let Some(dir) = &launch.export_material {
        match voicing::export_builtins(dir, launch.app.sample_rate.hz()) {
            Ok(paths) => paths.iter().for_each(|p| println!("{}", p.display())),
            Err(e) => {
                eprintln!("stave-play: {e}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    if launch.list_material || launch.export_material.is_some() {
        return std::process::ExitCode::SUCCESS;
    }
    if let Some(path) = &launch.verify_blessed {
        return verify_blessed(path, launch.tolerance_db);
    }
    if let Some(n) = &launch.null {
        return null_headless(n, &launch.app);
    }
    if !launch.characterise.candidates.is_empty() {
        return match characterise::run(&launch.characterise) {
            Ok(report) => {
                println!("{report}");
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("stave-play: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let voicing = match voicing::Voicing::new(&launch.app.voicing) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("stave-play: {e}");
            return std::process::ExitCode::from(2);
        }
    };
    let launch = launch.app;
    if let (Some(path), app::CaptureRegion::Editor) = (&launch.screenshot, launch.screenshot_region)
    {
        // A stave plugin's face writes its own picture there, offscreen,
        // once it has run a second (no screen capture, so no other
        // window can show in it); other editors fall back to the screen.
        let _ = std::fs::remove_file(path);
        std::env::set_var("STAVE_FACE_SNAPSHOT", path);
    }
    // Fits a 13" laptop screen with room for the dock; --window overrides.
    let size = launch.window.unwrap_or([1280.0, 800.0]);
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("stave-play")
        .with_inner_size(size)
        .with_min_inner_size([900.0, 560.0]);
    let options = eframe::NativeOptions {
        viewport,
        // The app dresses itself from the design system's tokens and
        // follows the OS theme itself (eframe's would reset the visuals).
        follow_system_theme: false,
        ..Default::default()
    };
    let result = eframe::run_native(
        "stave-play",
        options,
        Box::new(move |cc| Box::new(app::HostApp::new(cc, launch, voicing))),
    );
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stave-play: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Re-run every blessed candidate under `path` with this build and null
/// it against its blessed take; fails when any residual is above
/// `tolerance_db` (relative to the take).
/// The reference corpus's roles (`--material role:NAME`), and how many
/// items each has in this machine's library.
fn list_roles() {
    use stave_test::corpus::{Corpus, Spec};
    let corpus = Corpus::open();
    if let Err(skip) = &corpus {
        println!("\ncorpus roles (role:NAME[#N]) — {skip}");
    } else {
        println!("\ncorpus roles (role:NAME[#N]):");
    }
    for role in Spec::committed().roles {
        let items = match &corpus {
            Ok(c) => match c.role(&role.name) {
                Ok(items) => format!(
                    "{} items: {}",
                    items.len(),
                    items
                        .iter()
                        .map(|i| i.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Err(_) => "none in the library".into(),
            },
            Err(_) => String::new(),
        };
        println!("role:{:<14} {items}\n    {}", role.name, role.about);
    }
}

fn verify_blessed(path: &std::path::Path, tolerance_db: f64) -> std::process::ExitCode {
    let records = voicing::bless_records(path);
    if records.is_empty() {
        eprintln!("stave-play: no bless records at {}", path.display());
        return std::process::ExitCode::from(2);
    }
    let mut failed = false;
    for r in records {
        match voicing::verify_blessed(&r) {
            Ok(v) => {
                let moved = v.fingerprint_moved.as_ref().map_or(0, Vec::len);
                let ok = v.residual_db <= tolerance_db && moved == 0;
                failed |= !ok;
                let mut what = if v.bit_identical {
                    "bit-identical".to_string()
                } else {
                    format!("residual {:.1} dB", v.residual_db)
                };
                if let Some((total, band)) = v.null_nmr {
                    let verdict = stave_measure::perceptual::null::verdict(total, band);
                    what.push_str(&format!(
                        " ({verdict}: null NMR {total:.1} dB, worst band {band:.1} dB)"
                    ));
                }
                match &v.fingerprint_moved {
                    Some(m) if m.is_empty() => what.push_str(", fingerprint holds"),
                    Some(m) => what.push_str(&format!(
                        ", fingerprint moved in {} characteristics",
                        m.len()
                    )),
                    None => {}
                }
                println!(
                    "{}  {}  {what}  ({})",
                    if ok { "same   " } else { "CHANGED" },
                    v.label,
                    v.record.display()
                );
                for line in v.fingerprint_moved.iter().flatten() {
                    println!("         {line}");
                }
            }
            Err(e) => {
                failed = true;
                println!("ERROR    {}: {e}", r.display());
            }
        }
    }
    if failed {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

/// `--null A B`: print the verdict, write the residual if asked.
fn null_headless(n: &voicing::null::Headless, app: &app::Launch) -> std::process::ExitCode {
    let config = HostConfig {
        sample_rate: app.sample_rate,
        max_block: app.block_size,
        ..HostConfig::default()
    };
    match voicing::null::headless(n, config) {
        Ok((t, rate)) => {
            println!("{}", t.describe(rate));
            if let Some(path) = &n.residual {
                println!("residual (as heard) -> {}", path.display());
            }
            println!("hear it and ABX the pair: stave-play --compare '{}' --compare '{};ref' (Null test)", n.a, n.b);
            if t.inaudible {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("stave-play: {e}");
            std::process::ExitCode::from(2)
        }
    }
}

/// What the command line asks for: the app, or a headless voicing task.
struct Cli {
    app: app::Launch,
    verify_blessed: Option<PathBuf>,
    /// A blessed take counts as changed above this residual (dB re the
    /// take): numerical noise across machines passes, a real change fails.
    tolerance_db: f64,
    list_material: bool,
    export_material: Option<PathBuf>,
    characterise: characterise::Options,
    /// `--null A B` (with the voicing options' material and trim).
    null: Option<voicing::null::Headless>,
}

#[derive(Debug, PartialEq, thiserror::Error)]
enum ArgError {
    #[error("{0} needs a value")]
    MissingValue(&'static str),
    #[error("{flag}: invalid value '{value}'")]
    InvalidValue { flag: &'static str, value: String },
    #[error("unknown option '{0}'")]
    UnknownOption(String),
    #[error("unexpected argument '{0}'")]
    UnexpectedArgument(String),
}

/// `1280x800` → `[1280, 800]` (each side at least 200).
fn parse_size(s: &str) -> Option<[f32; 2]> {
    let (w, h) = s.split_once(['x', 'X'])?;
    let side = |v: &str| {
        v.trim()
            .parse::<f32>()
            .ok()
            .filter(|n| *n >= 200.0 && n.is_finite())
    };
    Some([side(w)?, side(h)?])
}

/// `Ok(None)` for --help.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Cli>, ArgError> {
    let mut l = app::Launch {
        plugin: None,
        sample_rate: HostConfig::default().sample_rate,
        block_size: project::DEFAULT_BLOCK,
        sets: Vec::new(),
        screenshot: None,
        screenshot_note: None,
        screenshot_region: app::CaptureRegion::Window,
        voicing: voicing::Launch::default(),
        view: None,
        theme: None,
        ui: Vec::new(),
        window: None,
        commands: Vec::new(),
    };
    let (mut verify_blessed, mut tolerance_db, mut list_material) = (None, -120.0, false);
    let mut export_material = None;
    let mut characterise = characterise::Options::default();
    let (mut null_pair, mut residual) = (None, None);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = |flag| it.next().ok_or(ArgError::MissingValue(flag));
        let bad = |flag, v: &str| ArgError::InvalidValue {
            flag,
            value: v.to_string(),
        };
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "-s" | "--sample-rate" => {
                let v = value("--sample-rate")?;
                l.sample_rate = v
                    .parse::<f64>()
                    .ok()
                    .and_then(|hz| SampleRate::new(hz).ok())
                    .ok_or_else(|| bad("--sample-rate", &v))?;
            }
            "-b" | "--block-size" => {
                let v = value("--block-size")?;
                l.block_size = v.parse().map_err(|_| bad("--block-size", &v))?;
            }
            "--screenshot" => l.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            "--view" => {
                let v = value("--view")?;
                l.view = Some(project::ViewId::parse(&v).ok_or_else(|| bad("--view", &v))?);
            }
            "--theme" => {
                let v = value("--theme")?;
                l.theme =
                    Some(app::theme::ThemeChoice::parse(&v).ok_or_else(|| bad("--theme", &v))?);
            }
            "--ui" => {
                let v = value("--ui")?;
                for item in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    l.ui.push(app::UiFlag::parse(item).ok_or_else(|| bad("--ui", item))?);
                }
            }
            "--command" => l.commands.push(value("--command")?),
            "--window" => {
                let v = value("--window")?;
                l.window = Some(parse_size(&v).ok_or_else(|| bad("--window", &v))?);
            }
            "--editor-only" => l.screenshot_region = app::CaptureRegion::Editor,
            "--note" => {
                let v = value("--note")?;
                l.screenshot_note = Some(v.parse().map_err(|_| bad("--note", &v))?);
            }
            "--face-trace" => {
                // A stave plugin's face (in this process) appends every
                // pointer and key event to PATH: a session that replays
                // as a test (`stave_face::Trace`, `FaceDriver::replay`).
                std::env::set_var("STAVE_FACE_TRACE", value("--face-trace")?);
            }
            "--set" => {
                let v = value("--set")?;
                let (k, x) = v.split_once('=').ok_or_else(|| bad("--set", &v))?;
                l.sets
                    .push((k.to_string(), x.parse().map_err(|_| bad("--set", &v))?));
            }
            "--compare" => {
                let v = value("--compare")?;
                voicing::Candidate::parse(&v).map_err(|_| bad("--compare", &v))?;
                l.voicing.candidates.push(v);
            }
            "--material" => l.voicing.material = Some(value("--material")?),
            "--trim" => {
                let v = value("--trim")?;
                l.voicing.trim_db = Some(v.parse().map_err(|_| bad("--trim", &v))?);
            }
            "--abx-trials" => {
                let v = value("--abx-trials")?;
                let n: u32 = v.parse().map_err(|_| bad("--abx-trials", &v))?;
                if n == 0 {
                    return Err(bad("--abx-trials", &v));
                }
                l.voicing.abx_trials = Some(n);
            }
            "--voicing-dir" => l.voicing.dir = Some(PathBuf::from(value("--voicing-dir")?)),
            "--verify-blessed" => verify_blessed = Some(PathBuf::from(value("--verify-blessed")?)),
            "--tolerance-db" => {
                let v = value("--tolerance-db")?;
                tolerance_db = v.parse().map_err(|_| bad("--tolerance-db", &v))?;
            }
            "--characterise" => {
                let v = value("--characterise")?;
                voicing::Candidate::parse(&v).map_err(|_| bad("--characterise", &v))?;
                characterise.candidates.push(v);
            }
            "--rates" => {
                let v = value("--rates")?;
                characterise.rates =
                    characterise::parse_rates(&v).ok_or_else(|| bad("--rates", &v))?;
            }
            "--tier" => {
                let v = value("--tier")?;
                characterise.tier = match v.to_ascii_lowercase().as_str() {
                    "t0" => stave_test::characterise::Tier::T0,
                    "t1" => stave_test::characterise::Tier::T1,
                    _ => return Err(bad("--tier", &v)),
                };
            }
            "--process-block" => {
                let v = value("--process-block")?;
                characterise.block = v
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| bad("--process-block", &v))?;
            }
            "--report" => characterise.out = Some(PathBuf::from(value("--report")?)),
            "--null" => {
                let a = value("--null")?;
                let b = it.next().ok_or(ArgError::MissingValue("--null"))?;
                for v in [&a, &b] {
                    voicing::Candidate::parse(v).map_err(|_| bad("--null", v))?;
                }
                null_pair = Some((a, b));
            }
            "--residual" => residual = Some(PathBuf::from(value("--residual")?)),
            "--list-material" => list_material = true,
            "--export-material" => {
                export_material = Some(PathBuf::from(value("--export-material")?))
            }
            s if s.starts_with('-') => return Err(ArgError::UnknownOption(arg)),
            _ if l.plugin.is_none() => l.plugin = Some(PathBuf::from(arg)),
            _ => return Err(ArgError::UnexpectedArgument(arg)),
        }
    }
    let null = null_pair.map(|(a, b)| voicing::null::Headless {
        a,
        b,
        material: l.voicing.material.clone(),
        trim_db: l.voicing.trim_db.unwrap_or(0.0),
        residual,
    });
    Ok(Some(Cli {
        null,
        app: l,
        verify_blessed,
        tolerance_db,
        list_material,
        export_material,
        characterise,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Option<app::Launch>, ArgError> {
        parse(s.split_whitespace().map(String::from)).map(|c| c.map(|c| c.app))
    }

    #[test]
    fn editor_only_narrows_the_screenshot_to_the_editor() {
        let l = p("X.vst3 --screenshot o.png --editor-only")
            .unwrap()
            .unwrap();
        assert_eq!(l.screenshot_region, app::CaptureRegion::Editor);
        let l = p("X.vst3 --screenshot o.png").unwrap().unwrap();
        assert_eq!(l.screenshot_region, app::CaptureRegion::Window);
    }

    #[test]
    fn parses_launch_options() {
        let l = p("X.vst3 -s 96000 --block-size 256 --set mix=0.5 --screenshot o.png --note 60")
            .unwrap()
            .unwrap();
        assert_eq!(
            (l.sample_rate.hz(), l.block_size.get(), l.screenshot_note),
            (96_000.0, 256, Some(60))
        );
        assert_eq!(l.sets, [("mix".to_string(), 0.5)]);
        assert_eq!(l.plugin, Some(PathBuf::from("X.vst3")));
    }

    #[test]
    fn parses_workbench_options() {
        let l = p("--view cpu --theme light --ui library,no-panel,palette --window 1024x700 --command tool:bench")
            .unwrap()
            .unwrap();
        assert_eq!(l.commands, ["tool:bench"]);
        assert_eq!(l.view, Some(project::ViewId::Perf));
        assert_eq!(l.theme, Some(app::theme::ThemeChoice::Light));
        assert_eq!(
            l.ui,
            [
                app::UiFlag::Library(true),
                app::UiFlag::Panel(false),
                app::UiFlag::Palette
            ]
        );
        assert_eq!(l.window, Some([1024.0, 700.0]));
        assert!(matches!(
            p("--view nope"),
            Err(ArgError::InvalidValue { flag: "--view", .. })
        ));
        assert!(matches!(
            p("--ui sidebar"),
            Err(ArgError::InvalidValue { flag: "--ui", .. })
        ));
        assert!(matches!(
            p("--window 10x10"),
            Err(ArgError::InvalidValue {
                flag: "--window",
                ..
            })
        ));
        assert!(matches!(
            p("--theme neon"),
            Err(ArgError::InvalidValue {
                flag: "--theme",
                ..
            })
        ));
    }

    #[test]
    fn rejects_garbage() {
        let invalid = |flag, value: &str| {
            Some(ArgError::InvalidValue {
                flag,
                value: value.into(),
            })
        };
        assert_eq!(
            p("--block-size zero").err(),
            invalid("--block-size", "zero")
        );
        assert_eq!(p("--block-size 0").err(), invalid("--block-size", "0"));
        assert_eq!(p("--set mix").err(), invalid("--set", "mix"));
        assert_eq!(p("--note").err(), Some(ArgError::MissingValue("--note")));
        assert_eq!(
            p("--bogus").err(),
            Some(ArgError::UnknownOption("--bogus".into()))
        );
        assert_eq!(
            p("A B").err(),
            Some(ArgError::UnexpectedArgument("B".into()))
        );
        assert!(p("--help").unwrap().is_none());
        assert_eq!(p("--abx-trials 0").err(), invalid("--abx-trials", "0"));
        assert_eq!(
            p("--compare x.vst3;drive").err(),
            invalid("--compare", "x.vst3;drive")
        );
    }

    #[test]
    fn parses_voicing_options() {
        let args = [
            "--compare",
            "dry;ref",
            "--compare",
            "stage:clipper/diode;drive=0.6",
            "--material",
            "drum loop",
            "--trim",
            "-6",
            "--abx-trials",
            "60",
            "--voicing-dir",
            "/tmp/v",
        ];
        let c = parse(args.into_iter().map(String::from)).unwrap().unwrap();
        let v = &c.app.voicing;
        assert_eq!(v.candidates, ["dry;ref", "stage:clipper/diode;drive=0.6"]);
        assert_eq!(v.material.as_deref(), Some("drum loop"));
        assert_eq!((v.trim_db, v.abx_trials), (Some(-6.0), Some(60)));
        assert_eq!(v.dir, Some(PathBuf::from("/tmp/v")));
        assert!(v.wants_voicing());
        let c = parse(
            ["--verify-blessed", "b", "--tolerance-db", "-90"]
                .into_iter()
                .map(String::from),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (c.verify_blessed, c.tolerance_db),
            (Some(PathBuf::from("b")), -90.0)
        );
    }

    #[test]
    fn parses_null_options() {
        let args = [
            "--null",
            "stage:clipper/diode",
            "wav:take.wav",
            "--material",
            "role:vocal#2",
            "--trim",
            "-3",
            "--residual",
            "r.wav",
        ];
        let c = parse(args.into_iter().map(String::from)).unwrap().unwrap();
        let n = c.null.unwrap();
        assert_eq!(
            (n.a.as_str(), n.b.as_str()),
            ("stage:clipper/diode", "wav:take.wav")
        );
        assert_eq!(
            (n.material.as_deref(), n.trim_db),
            (Some("role:vocal#2"), -3.0)
        );
        assert_eq!(n.residual, Some(PathBuf::from("r.wav")));
        assert!(!c.app.voicing.wants_voicing(), "headless: no window");
        assert_eq!(
            p("--null dry").err(),
            Some(ArgError::MissingValue("--null"))
        );
        assert!(matches!(
            p("--null dry x.vst3;drive"),
            Err(ArgError::InvalidValue { flag: "--null", .. })
        ));
    }

    #[test]
    fn parses_characterise_options() {
        let args = [
            "--characterise",
            "stage:circuit/ts808",
            "--characterise",
            "au:Some Effect;Drive=1",
            "--rates",
            "48000",
            "--tier",
            "t0",
            "--process-block",
            "128",
            "--report",
            "r.md",
        ];
        let c = parse(args.into_iter().map(String::from))
            .unwrap()
            .unwrap()
            .characterise;
        assert_eq!(
            c.candidates,
            ["stage:circuit/ts808", "au:Some Effect;Drive=1"]
        );
        assert_eq!(
            (c.rates, c.block, c.tier),
            (vec![48_000.0], 128, stave_test::characterise::Tier::T0)
        );
        assert_eq!(c.out, Some(PathBuf::from("r.md")));
        assert!(parse(["--tier", "t9"].into_iter().map(String::from)).is_err());
    }
}
