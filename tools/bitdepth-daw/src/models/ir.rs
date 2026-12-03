//! Impulse responses: how Bloom tells one from a sample, and the ones in
//! the captures folder.
//!
//! **The rule** (for a `.wav` dropped from Finder): a WAV shorter than
//! [`IR_SECONDS`] dropped on a track that already has Replica is loaded
//! as that Replica's impulse response; any other audio — longer, another
//! format, or onto a track with no Replica — is imported as a clip, as
//! always. Cab and room responses run from a few milliseconds to about a
//! second; a one-shot sample under 2 s dropped on an amp track is the
//! rare case, and undo or a drop onto another track covers it. For an
//! explicit choice the browser's Amp models place lists the captures'
//! responses under "Impulse responses": dragging one of those is always
//! an IR.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// A WAV shorter than this, dropped on a Replica track, is its IR.
pub const IR_SECONDS: f64 = 2.0;
/// Capture folders the listing walks into.
const DEPTH: usize = 3;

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
    let mut head = Vec::with_capacity(4096);
    File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    if head.len() < 12 || &head[..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    let u16_at = |i: usize| head.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |i: usize| {
        head.get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (mut i, mut rate, mut align) = (12usize, 0u32, 0u16);
    while i + 8 <= head.len() {
        let size = u32_at(i + 4)? as usize;
        match &head[i..i + 4] {
            b"fmt " => {
                rate = u32_at(i + 12)?;
                align = u16_at(i + 20)?;
            }
            // The data chunk's declared size (the samples need not be in the head).
            b"data" if rate > 0 && align > 0 => {
                // A size the file cannot hold (0xFFFFFFFF from a streaming writer) is unknown.
                let len = std::fs::metadata(path).ok()?.len() as usize;
                let size = size.min(len.saturating_sub(i + 8));
                return Some(size as f64 / f64::from(align) / f64::from(rate));
            }
            _ => {}
        }
        i += 8 + size + (size & 1);
    }
    None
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

/// The responses under `captures` as Replica's own IR menu lists them:
/// every `.wav` three folders deep except a device capture's
/// `input.wav` / `output.wav`, by name.
pub fn captures_irs(captures: &Path) -> Vec<IrEntry> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<IrEntry>) {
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
                    walk(&p, depth - 1, out);
                }
            } else if is_wav(&p) && name != "input.wav" && name != "output.wav" {
                out.push(IrEntry {
                    name: title(&p),
                    seconds: wav_seconds(&p),
                    path: p,
                });
            }
        }
    }
    let mut out = Vec::new();
    walk(captures, DEPTH, &mut out);
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

#[cfg(test)]
pub(crate) fn write_wav(path: &Path, rate: u32, frames: usize) {
    let mut b = b"RIFF".to_vec();
    b.extend(((36 + frames * 4) as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(3u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * 4).to_le_bytes());
    b.extend(4u16.to_le_bytes());
    b.extend(32u16.to_le_bytes());
    b.extend(b"data");
    b.extend(((frames * 4) as u32).to_le_bytes());
    for i in 0..frames {
        b.extend(((-(i as f32) / 200.0).exp()).to_le_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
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
    fn the_captures_responses_are_listed_as_replica_lists_them() {
        let dir = crate::projects::scratch("ir-captures");
        write_wav(&dir.join("Synthetic 4x12 Cab/ir.wav"), 48_000, 4_000);
        write_wav(&dir.join("Hall.wav"), 48_000, 9_600);
        write_wav(&dir.join("Amp/input.wav"), 48_000, 100);
        write_wav(&dir.join("Amp/output.wav"), 48_000, 100);
        let names: Vec<String> = captures_irs(&dir).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Hall", "Synthetic 4x12 Cab"]);
    }
}
