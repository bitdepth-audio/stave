//! **Folder** — writing and reading a capture folder.
//!
//! A write validates first and writes nothing if the capture is
//! invalid; each file is written beside its final name and renamed into
//! place, `capture.json` last, so a folder with a `capture.json` is
//! complete. A read validates what it loaded.

use std::fs;
use std::path::{Path, PathBuf};

use super::capture::Capture;
use super::manifest::Manifest;
use super::wav;

pub const MANIFEST: &str = "capture.json";
pub const INPUT: &str = "input.wav";
pub const OUTPUT: &str = "output.wav";
pub const IR: &str = "ir.wav";

/// Write `capture` to `dir` (created if missing).
pub fn write_capture(dir: &Path, capture: &Capture) -> Result<(), String> {
    capture.validate()?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let sr = capture.manifest.sample_rate;
    let staged = |name: &str| dir.join(format!(".{name}.partial"));
    let mut files: Vec<(PathBuf, &str)> = Vec::new();

    wav::write(&staged(INPUT), sr, std::slice::from_ref(&capture.input))?;
    files.push((staged(INPUT), INPUT));
    wav::write(&staged(OUTPUT), sr, &capture.output)?;
    files.push((staged(OUTPUT), OUTPUT));
    if let Some(ir) = &capture.ir {
        wav::write(&staged(IR), sr, ir)?;
        files.push((staged(IR), IR));
    } else if dir.join(IR).exists() {
        fs::remove_file(dir.join(IR)).map_err(|e| format!("{}: {e}", dir.join(IR).display()))?;
    }
    let json = serde_json::to_string_pretty(&capture.manifest)
        .map_err(|e| format!("capture.json: {e}"))?;
    fs::write(staged(MANIFEST), json + "\n")
        .map_err(|e| format!("{}: {e}", staged(MANIFEST).display()))?;
    files.push((staged(MANIFEST), MANIFEST));

    for (from, name) in files {
        let to = dir.join(name);
        fs::rename(&from, &to)
            .map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))?;
    }
    Ok(())
}

/// Read and validate the capture in `dir`.
pub fn read_capture(dir: &Path) -> Result<Capture, String> {
    let path = dir.join(MANIFEST);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let input = load(dir, INPUT, manifest.sample_rate)?;
    if input.len() != 1 {
        return Err(format!(
            "{INPUT} has {} channels; it must be mono",
            input.len()
        ));
    }
    let output = load(dir, OUTPUT, manifest.sample_rate)?;
    let ir = match manifest.kind {
        super::Kind::Ir => Some(load(dir, IR, manifest.sample_rate)?),
        super::Kind::Device => None,
    };
    let capture = Capture {
        manifest,
        input: input.into_iter().next().unwrap_or_default(),
        output,
        ir,
    };
    capture.validate()?;
    Ok(capture)
}

fn load(dir: &Path, name: &str, sample_rate: u32) -> Result<Vec<Vec<f32>>, String> {
    let audio = wav::read(&dir.join(name))?;
    if audio.sample_rate != sample_rate {
        return Err(format!(
            "{name} is at {} Hz but capture.json says {sample_rate}",
            audio.sample_rate
        ));
    }
    Ok(audio.channels)
}
