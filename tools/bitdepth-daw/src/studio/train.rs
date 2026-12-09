//! Training a Replica model from a device capture: the MLX trainer
//! (`tools/replica-train`) runs as its own process under `uv`, its
//! progress lines read back for the window, and the model lands beside
//! the captures, where Replica's model menu lists it.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use super::capture::captures_dir;

/// How a training run is going.
#[derive(Clone, Debug, Default, Serialize)]
pub enum TrainState {
    #[default]
    Idle,
    Running {
        line: String,
    },
    Done {
        model: String,
        line: String,
    },
    Failed {
        error: String,
    },
}

pub type Training = Arc<Mutex<TrainState>>;

/// The trainer project: `BITDEPTH_TRAINER`, else the source tree's.
fn trainer_dir() -> Option<PathBuf> {
    std::env::var_os("BITDEPTH_TRAINER")
        .map(PathBuf::from)
        .or_else(|| Some(crate::projects::home().join("projects/stave/tools/replica-train")))
        .filter(|d| d.join("pyproject.toml").exists())
}

/// `uv`, where Homebrew or the installer put it (apps don't get a shell's PATH).
fn uv() -> Option<PathBuf> {
    let home = crate::projects::home();
    [
        PathBuf::from("/opt/homebrew/bin/uv"),
        PathBuf::from("/usr/local/bin/uv"),
        home.join(".local/bin/uv"),
        home.join(".cargo/bin/uv"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

/// Train a model from capture folder `capture` for at most `minutes`.
pub fn start_training(
    training: &Training,
    capture: &Path,
    arch: &str,
    minutes: u32,
) -> Result<(), String> {
    if matches!(*training.lock().unwrap(), TrainState::Running { .. }) {
        return Err("a model is already training".into());
    }
    let dir = trainer_dir()
        .ok_or("the Replica trainer is not installed (set BITDEPTH_TRAINER to its folder)")?;
    let uv = uv().ok_or("training needs uv (brew install uv)")?;
    let name = capture
        .file_name()
        .map_or("model".into(), |n| n.to_string_lossy().into_owned());
    let out = captures_dir().join(format!("{name}.replica.json"));
    let mut child = Command::new(uv)
        .arg("run")
        .arg("--project")
        .arg(&dir)
        .arg("replica-train")
        .arg(capture)
        .args([
            "--arch",
            arch,
            "--minutes",
            &minutes.to_string(),
            "--max-gb",
            "4",
            "--out",
        ])
        .arg(&out)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start the trainer: {e}"))?;
    *training.lock().unwrap() = TrainState::Running {
        line: "Starting…".into(),
    };
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let t = training.clone();
    std::thread::Builder::new()
        .name("bitdepth-train".into())
        .spawn(move || {
            let errors = std::thread::spawn(move || {
                stderr
                    .map(|e| {
                        BufReader::new(e)
                            .lines()
                            .map_while(Result::ok)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
            });
            let mut last_line = "Starting…".to_string();
            if let Some(o) = stdout {
                for line in BufReader::new(o).lines().map_while(Result::ok) {
                    last_line = line.clone();
                    if let TrainState::Running { line: cur } = &mut *t.lock().unwrap() {
                        *cur = line;
                    }
                }
            }
            let status = child.wait();
            let err_text = errors.join().unwrap_or_default();
            let mut s = t.lock().unwrap();
            *s = match status {
                Ok(st) if st.success() => TrainState::Done {
                    model: out.display().to_string(),
                    line: last_line,
                },
                Ok(_) => TrainState::Failed {
                    error: err_text
                        .lines()
                        .last()
                        .unwrap_or("the trainer failed")
                        .to_string(),
                },
                Err(e) => TrainState::Failed {
                    error: e.to_string(),
                },
            };
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}
