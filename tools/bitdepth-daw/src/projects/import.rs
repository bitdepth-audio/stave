//! Bringing an audio file into a project: decode it, convert it to the
//! session's rate, and write it into `<project>/Samples/Imported/` as a
//! float WAV, so the project owns its copy and plays it without
//! converting. A WAV already inside the project at the right rate is used
//! where it is. All of it — waveform peaks included — runs on the caller's
//! thread with no lock held, so a long file never stalls the window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{decode, resample};
use crate::media::{self, Media};

/// Where imported files go, inside the project.
pub const FOLDER: &str = "Samples/Imported";

pub struct Imported {
    /// The file, relative to the project folder.
    pub file: String,
    /// The clip's name (the source file's).
    pub name: String,
    pub media: Arc<Media>,
}

/// Import `source` into `project` at `rate` Hz.
pub fn import(project: &Path, source: &Path, rate: u32) -> Result<Imported, String> {
    if !decode::is_audio(source) {
        return Err(format!(
            "{}: not an audio file Bitdepth reads (WAV, AIFF, FLAC, MP3, M4A/AAC)",
            source.display()
        ));
    }
    let name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Audio")
        .to_string();
    let decoded = decode::decode(source)?;
    // A WAV inside the project at the session rate needs no copy.
    if let Ok(inside) = source.strip_prefix(project) {
        let is_wav = source
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        if is_wav && decoded.rate == rate {
            let file = session_path(inside);
            let media = media::load(project, &file)?;
            return Ok(Imported { file, name, media });
        }
    }
    let channels: Vec<Vec<f32>> = decoded
        .channels
        .iter()
        .map(|c| resample::resample(c, decoded.rate, rate))
        .collect();
    let dir = project.join(FOLDER);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let dest = free_name(&dir, &name);
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Written by the one WAV writer the app has (the export's).
        use crate::export::{Format, Writer};
        let tmp = dest.with_extension("wav.part");
        let count = u16::try_from(channels.len()).map_err(|_| "too many channels")?;
        let frames = channels.first().map_or(0, Vec::len);
        let mut w = Writer::create(&tmp, count, frames as u64, rate, Format::Float32)?;
        let slices: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
        w.put(&slices, 1.0)?;
        w.finish()?;
        std::fs::rename(&tmp, &dest)
            .map_err(|e| format!("could not write {}: {e}", dest.display()))?;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (channels, rate);
    let file = session_path(dest.strip_prefix(project).unwrap_or(&dest));
    // Played from the file just written, streamed like any other.
    let media = media::load(project, &file)?;
    Ok(Imported { file, name, media })
}

/// A path inside the project as the session stores it: `/` between its
/// parts on every OS, so a session file opens anywhere.
fn session_path(inside: &Path) -> String {
    let parts: Vec<_> = inside.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("/")
}

/// `<dir>/<name>.wav`, or `<name> 2.wav`, `<name> 3.wav` … if taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    (1..)
        .map(|n| {
            dir.join(if n == 1 {
                format!("{name}.wav")
            } else {
                format!("{name} {n}.wav")
            })
        })
        .find(|p| !p.exists())
        .expect("some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_host::wav;

    #[test]
    fn a_44_1_khz_file_lands_in_the_project_at_48_khz() {
        let root = crate::projects::scratch("import");
        let (project, outside) = (root.join("Song"), root.join("Finder"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let src = outside.join("Kick.wav");
        wav::write(
            &src,
            &wav::Audio {
                sample_rate: 44_100,
                channels: vec![vec![0.25; 44_100]],
            },
        )
        .unwrap();
        let a = import(&project, &src, 48_000).unwrap();
        assert_eq!(a.file, "Samples/Imported/Kick.wav");
        assert_eq!(a.name, "Kick");
        assert_eq!(a.media.rate, 48_000);
        assert_eq!(a.media.audio.frames() as usize, 48_000);
        assert!((a.media.seconds - 1.0).abs() < 1e-9);
        let written = wav::read(&project.join(&a.file)).unwrap();
        assert_eq!(
            (written.sample_rate, written.channels[0].len()),
            (48_000, 48_000)
        );
        let middle = written.channels[0][24_000];
        assert!(
            (middle - 0.25).abs() < 1e-3,
            "written at its level: {middle}"
        );
        // A second import of the same name gets its own file.
        assert_eq!(
            import(&project, &src, 48_000).unwrap().file,
            "Samples/Imported/Kick 2.wav"
        );
    }

    #[test]
    fn a_project_wav_at_the_session_rate_is_used_in_place() {
        let project = crate::projects::scratch("import-inside");
        let take = project.join("Take 1.wav");
        wav::write(
            &take,
            &wav::Audio {
                sample_rate: 48_000,
                channels: vec![vec![0.0; 480]],
            },
        )
        .unwrap();
        assert_eq!(import(&project, &take, 48_000).unwrap().file, "Take 1.wav");
        assert!(!project.join(FOLDER).exists());
    }

    #[test]
    fn other_files_are_refused() {
        let project = crate::projects::scratch("import-refused");
        assert!(import(&project, Path::new("/tmp/readme.txt"), 48_000).is_err());
    }
}
