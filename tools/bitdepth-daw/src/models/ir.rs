//! Impulse responses: how Bloom tells one from a sample, and the ones in
//! the model folders.
//!
//! **The rule** (for a `.wav` dropped from Finder): a WAV shorter than
//! [`IR_SECONDS`] dropped on a track that already has Replica is loaded
//! as that Replica's impulse response; any other audio — longer, another
//! format, or onto a track with no Replica — is imported as a clip, as
//! always. Cab and room responses run from a few milliseconds to about a
//! second; a one-shot sample under 2 s dropped on an amp track is the
//! rare case, and undo or a drop onto another track covers it. For an
//! explicit choice the browser's Amp models place lists the short WAVs
//! of every model folder (built in or added) under "Impulse responses":
//! dragging one of those is always an IR.

use std::fs::File;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// A WAV shorter than this, dropped on a Replica track, is its IR.
pub const IR_SECONDS: f64 = 2.0;

/// A response the browser offers.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IrEntry {
    pub name: String,
    pub path: PathBuf,
    pub seconds: Option<f64>,
}

fn is_wav(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

/// The length of the WAV at `path`, seconds, from its header alone.
pub fn wav_seconds(path: &Path) -> Option<f64> {
    let mut file = std::io::BufReader::new(File::open(path).ok()?);
    let header = stave_wav::Header::read(&mut file).ok()?;
    (header.format.rate > 0).then(|| header.seconds())
}

/// A WAV that, dropped on a Replica track, loads as its IR.
pub fn looks_like_ir(path: &Path) -> bool {
    is_wav(path) && wav_seconds(path).is_some_and(|s| s < IR_SECONDS)
}

/// The name a response shows under: a capture folder's `ir.wav` is named
/// after its folder, any other file after itself.
fn title(path: &Path) -> String {
    let file = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    if file.eq_ignore_ascii_case("ir.wav") {
        if let Some(dir) = path.parent().and_then(Path::file_name) {
            return dir.to_string_lossy().into_owned();
        }
    }
    path.file_stem()
        .map_or(file, |s| s.to_string_lossy().into_owned())
}

/// The responses in `folders` (each with how many folders deep to walk):
/// every `.wav` shorter than [`IR_SECONDS`] except a device capture's
/// `input.wav` / `output.wav`, once each however many folders reach it,
/// by name.
pub fn folder_irs(folders: &[(PathBuf, usize)]) -> Vec<IrEntry> {
    fn walk(
        dir: &Path,
        depth: usize,
        seen: &mut std::collections::HashSet<PathBuf>,
        out: &mut Vec<IrEntry>,
    ) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for p in read.flatten().map(|e| e.path()) {
            let name = p
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().to_ascii_lowercase());
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, seen, out);
                }
            } else if is_wav(&p)
                && wav_seconds(&p).is_some_and(|s| s < IR_SECONDS)
                && name != "input.wav"
                && name != "output.wav"
                && seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone()))
            {
                out.push(IrEntry {
                    name: title(&p),
                    seconds: wav_seconds(&p),
                    path: p,
                });
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (folder, depth) in folders {
        walk(folder, *depth, &mut seen, &mut out);
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

#[cfg(test)]
pub(crate) fn write_wav(path: &Path, rate: u32, frames: usize) {
    let decay: Vec<f32> = (0..frames).map(|i| (-(i as f32) / 200.0).exp()).collect();
    let mut file = Vec::new();
    stave_wav::write(&mut file, rate, stave_wav::Sample::F32, &[decay]).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, file).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_wavs_are_responses_and_long_ones_samples() {
        let dir = crate::projects::scratch("ir-length");
        write_wav(&dir.join("cab.wav"), 48_000, 24_000);
        write_wav(&dir.join("loop.wav"), 44_100, 44_100 * 3);
        assert_eq!(wav_seconds(&dir.join("cab.wav")), Some(0.5));
        assert!(looks_like_ir(&dir.join("cab.wav")));
        assert!(!looks_like_ir(&dir.join("loop.wav")));
        std::fs::write(dir.join("fake.wav"), b"nope").unwrap();
        assert!(!looks_like_ir(&dir.join("fake.wav")));
    }

    #[test]
    fn short_responses_from_all_model_folders_are_listed_once() {
        let dir = crate::projects::scratch("ir-captures");
        write_wav(&dir.join("Synthetic 4x12 Cab/ir.wav"), 48_000, 4_000);
        write_wav(&dir.join("Hall.wav"), 48_000, 9_600);
        write_wav(&dir.join("Amp/input.wav"), 48_000, 100);
        write_wav(&dir.join("Amp/output.wav"), 48_000, 100);
        write_wav(&dir.join("Models/added.wav"), 48_000, 1_000);
        write_wav(&dir.join("Models/long.wav"), 48_000, 48_000 * 3);
        let names: Vec<String> = folder_irs(&[(dir.clone(), 3), (dir.join("Models"), 3)])
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["added", "Hall", "Synthetic 4x12 Cab"]);
    }
}
