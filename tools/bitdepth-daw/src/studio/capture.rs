//! Hardware capture: play an impulse-response sweep or a device-modelling
//! signal out of an I/O port, record the gear's return on another, then
//! analyse it off the main thread and save a capture folder (the format
//! in `bitdepth-capture`) under `~/Music/Bitdepth/Captures/`.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use bitdepth_capture::{device, ir, write_capture, Capture};
use serde::Serialize;

use super::{Activity, Shared, Studio};
use crate::processors::ProbeStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureKind {
    /// A cab through a mic, a reverb, a room: its impulse response.
    Ir,
    /// An amp, preamp or pedal: data to train a model of it.
    Device,
}

/// What a capture is doing, for the window and the API.
#[derive(Clone, Debug, Default, Serialize)]
pub struct CaptureState {
    pub running: bool,
    pub analysing: bool,
    /// 0..1 while it plays.
    pub progress: f32,
    /// The return's peak so far, dBFS.
    pub peak_dbfs: f32,
    /// The last capture's folder and a one-line verdict, or its failure.
    pub saved: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
}

/// A capture in progress.
pub(super) struct Run {
    kind: CaptureKind,
    name: String,
    sample_rate: u32,
    level_db: f64,
    status: Arc<ProbeStatus>,
    analysis: Option<Receiver<Result<(PathBuf, String), String>>>,
}

/// Where captures are kept.
pub(crate) fn captures_dir() -> PathBuf {
    dirs_home().join("Music/Bitdepth/Captures")
}

fn dirs_home() -> PathBuf {
    crate::projects::home()
}

#[cfg(not(target_arch = "wasm32"))]
fn plan_ir(sr: u32, level_db: f64) -> Result<ir::Plan, String> {
    ir::Plan::new(
        sr,
        ir::Options {
            level_dbfs: level_db,
            ..ir::Options::default()
        },
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn plan_device(sr: u32, level_db: f64) -> Result<device::Plan, String> {
    device::Plan::new(sr)?.with_send_level(level_db)
}

impl Studio {
    /// Follow a capture: when the recording is in, analyse it on a thread;
    /// when the analysis is in, report it.
    pub(super) fn poll_capture(&mut self) {
        let Some(run) = self.capture.as_mut() else {
            return;
        };
        if run.analysis.is_none() {
            let rec = self.rig.as_mut().and_then(|r| r.take_probe());
            let Some(rec) = rec else { return };
            let (tx, rx) = channel();
            let (kind, name, sr, level) =
                (run.kind, run.name.clone(), run.sample_rate, run.level_db);
            let spawned = std::thread::Builder::new()
                .name("bitdepth-capture".into())
                .spawn(move || {
                    // The window may have gone; a lost result has nobody to tell.
                    let _ = tx.send(analyse(kind, &name, sr, level, &rec));
                });
            run.analysis = Some(rx);
            if let Err(e) = spawned {
                self.capture = None;
                self.capture_state = CaptureState {
                    error: Some(format!("could not start the analysis: {e}")),
                    ..CaptureState::default()
                };
            }
            // The recording is in: the probe leaves the graph as capturing ends.
            self.set_activity(Activity::Idle);
            return;
        }
        let Some(done) = run.analysis.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.capture = None;
        self.notify();
        match done {
            Ok((dir, summary)) => {
                self.capture_state = CaptureState {
                    saved: Some(dir.display().to_string()),
                    summary: Some(summary),
                    ..CaptureState::default()
                };
            }
            Err(e) => {
                self.capture_state = CaptureState {
                    error: Some(e),
                    ..CaptureState::default()
                }
            }
        }
    }

    /// Capturing ended (see `set_activity`): the probe leaves the rig and
    /// the graph, and a run still waiting for its recording goes with it
    /// (one being analysed stays until its result is in).
    pub(super) fn release_probe(&mut self) {
        if self.capture.as_ref().is_some_and(|r| r.analysis.is_none()) {
            self.capture = None;
        }
        if let Some(rig) = self.rig.as_mut() {
            rig.cancel_probe();
        }
        self.rebuild();
    }

    /// The capture's state now.
    pub(super) fn capture_now(&self) -> CaptureState {
        let mut s = self.capture_state.clone();
        if let Some(run) = &self.capture {
            let st = &run.status;
            s.running = run.analysis.is_none();
            s.analysing = run.analysis.is_some();
            let total = st.total.load(Relaxed).max(1);
            s.progress = st.done.load(Relaxed) as f32 / total as f32;
            s.peak_dbfs = 20.0 * st.peak().max(1e-9).log10();
        }
        s
    }
}

/// Analyse a recording and save its capture folder; returns the folder
/// and a one-line verdict.
#[cfg(not(target_arch = "wasm32"))]
fn analyse(
    kind: CaptureKind,
    name: &str,
    sr: u32,
    level_db: f64,
    rec: &[Vec<f32>],
) -> Result<(PathBuf, String), String> {
    let stamp = chrono_stamp();
    let dir = captures_dir().join(format!("{name} {stamp}"));
    let (capture, summary) = match kind {
        CaptureKind::Ir => {
            let plan = plan_ir(sr, level_db)?;
            let r = ir::analyze(&plan, rec)?;
            let summary = format!(
                "IR: {:.0} ms long, {:.0} dB peak SNR, noise floor {:.0} dBFS",
                r.ir.first().map_or(0, Vec::len) as f64 / f64::from(sr) * 1000.0,
                r.peak_snr_db,
                r.noise_floor_dbfs
            );
            (Capture::ir(name, &plan, rec, r)?, summary)
        }
        CaptureKind::Device => {
            let plan = plan_device(sr, level_db)?;
            let r = device::analyze(&plan, rec)?;
            let q = &r.quality;
            let clip = if q.clipped {
                " — the return clipped: turn the gear's output down and capture again"
            } else {
                ""
            };
            let summary = format!(
                "Device: latency {} frames, repeatability ESR {:.4}, noise floor {:.0} dBFS{clip}",
                r.latency_frames, q.repeat_esr, q.noise_floor_dbfs
            );
            (Capture::device(name, &plan, r), summary)
        }
    };
    write_capture(&dir, &capture)?;
    Ok((dir, summary))
}

/// Local date and time for folder names, without a date crate.
fn chrono_stamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y-%m-%d %H.%M")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or_else(|| "now".into(), |s| s.trim().to_string())
}

#[cfg(target_arch = "wasm32")]
fn analyse(
    _kind: CaptureKind,
    _name: &str,
    _sr: u32,
    _level_db: f64,
    _rec: &[Vec<f32>],
) -> Result<(PathBuf, String), String> {
    Err("Hardware capture is not available in the browser".into())
}

/// Start a capture: `kind` out of output port `out`, back on input port
/// `input`, sent at `level_db` dBFS, saved as `name`.
#[cfg(not(target_arch = "wasm32"))]
pub fn start_capture(
    st: &Shared,
    kind: CaptureKind,
    out: &str,
    input: &str,
    level_db: f64,
    name: &str,
) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    if !s.activity.is_idle() || s.capture.is_some() {
        return Err("stop playback (and any capture) first".into());
    }
    if !(-60.0..=0.0).contains(&level_db) {
        return Err("send level must be between -60 and 0 dBFS".into());
    }
    let io = s.io();
    let outs = io
        .output(out)
        .ok_or_else(|| format!("no output port \"{out}\""))?
        .channels
        .clone();
    let ins = io
        .input(input)
        .ok_or_else(|| format!("no input port \"{input}\""))?
        .channels
        .clone();
    let sr = s.rig()?.status().sample_rate.round() as u32;
    let signal: Vec<f32> = match kind {
        CaptureKind::Ir => plan_ir(sr, level_db)?.signal(),
        CaptureKind::Device => plan_device(sr, level_db)?.signal(),
    };
    let status = s.rig()?.begin_probe(signal.into(), outs, ins);
    let name = if name.trim().is_empty() {
        "Capture".to_string()
    } else {
        name.trim().to_string()
    };
    s.capture = Some(Run {
        kind,
        name,
        sample_rate: sr,
        level_db,
        status,
        analysis: None,
    });
    s.capture_state = CaptureState::default();
    s.set_activity(Activity::Capturing);
    s.rebuild();
    Ok(())
}

/// Stop a capture in progress (nothing is saved).
pub fn cancel_capture(st: &Shared) {
    let mut s = crate::studio::lock(st);
    if s.activity.is_capturing() {
        s.set_activity(Activity::Idle);
    } else if s.capture.take().is_some() {
        // Its recording is being analysed: the result is dropped.
        s.notify();
    }
}

/// The capture's state.
pub fn capture_state(st: &Shared) -> CaptureState {
    crate::studio::lock(st).capture_now()
}

#[cfg(target_arch = "wasm32")]
pub fn start_capture(
    _st: &Shared,
    _kind: CaptureKind,
    _out: &str,
    _input: &str,
    _level_db: f64,
    _name: &str,
) -> Result<(), String> {
    Err("Hardware capture is not available in the browser".into())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::prefs::IoSetup;
    use crate::studio::{lock, start_play, stop, test_shared};

    /// A studio on a rig without a hardware stream, with a capture playing.
    fn capturing() -> Shared {
        let st = test_shared(Vec::new());
        {
            let mut s = lock(&st);
            s.attach(crate::rig::Rig::without_stream().unwrap());
            let device = s.rig.as_ref().unwrap().status().output.clone();
            let ports = IoSetup::from_channels(&["Return".into()], &["L".into(), "R".into()]);
            s.prefs.io.insert(device, ports);
        }
        start_capture(&st, CaptureKind::Ir, "L + R", "Return", -12.0, "test").unwrap();
        {
            let s = lock(&st);
            assert_eq!(s.activity, Activity::Capturing);
            assert!(s.rig.as_ref().unwrap().probing());
            assert!(s.capture_now().running);
        }
        st
    }

    #[test]
    fn however_a_capture_ends_its_probe_leaves_the_rig() {
        type End = fn(&Shared);
        let routes: [(&str, End); 4] = [
            ("Stop", stop),
            ("cancel", cancel_capture),
            ("a halt (a device or project change)", |st| lock(st).halt()),
            ("the activity ending", |st| {
                lock(st).set_activity(Activity::Idle);
            }),
        ];
        for (route, end) in routes {
            let st = capturing();
            end(&st);
            let s = lock(&st);
            assert_eq!(s.activity, Activity::Idle, "{route}");
            assert!(!s.rig.as_ref().unwrap().probing(), "{route}");
            assert!(s.capture.is_none(), "{route}");
            assert!(!s.capture_now().running, "{route}");
        }
    }

    #[test]
    fn after_stop_ends_a_capture_playback_and_the_next_capture_start() {
        let st = capturing();
        stop(&st);
        start_play(&st).unwrap();
        stop(&st);
        start_capture(&st, CaptureKind::Ir, "L + R", "Return", -12.0, "again").unwrap();
        assert!(lock(&st).rig.as_ref().unwrap().probing());
    }

    #[test]
    fn a_capture_refuses_to_start_over_another_activity() {
        let st = capturing();
        stop(&st);
        start_play(&st).unwrap();
        let refused = start_capture(&st, CaptureKind::Ir, "L + R", "Return", -12.0, "late");
        assert_eq!(refused, Err("stop playback (and any capture) first".into()));
        assert!(!lock(&st).rig.as_ref().unwrap().probing());
    }
}
