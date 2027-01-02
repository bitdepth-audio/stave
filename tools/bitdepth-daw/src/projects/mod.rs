//! Projects on disk. A project is a folder holding `session.json` and its
//! audio (recorded takes, `Samples/Imported/`), with rolling backups in
//! `Backup/` and, while it has unsaved changes, a crash-recovery journal.
//! Projects live in `~/Music/Bitdepth/`, templates in its `Templates/`.
//! The studio's side — opening, saving, importing — is `studio/project.rs`.

pub mod als;
pub mod atomic;
pub mod backup;
pub mod decode;
pub mod dialogs;
mod dirs;
pub mod import;
pub mod import_report;
pub mod menu;
pub mod recovery;
pub mod resample;
pub mod template;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::session::{Session, SESSION};

/// The user's home folder.
pub fn home() -> PathBuf {
    dirs::home(|v| std::env::var_os(v))
}

/// Where projects live: `~/Music/Bitdepth`.
pub fn root() -> PathBuf {
    home().join("Music").join("Bitdepth")
}

pub fn templates() -> PathBuf {
    root().join("Templates")
}

/// Hardware captures (the browser lists them).
pub fn captures() -> PathBuf {
    root().join("Captures")
}

/// The settings folder `--profile` chose, if it did.
static PROFILE: OnceLock<PathBuf> = OnceLock::new();

/// Keep this run's settings, crash reports, running marker and plugin
/// safe mode in `dir` instead of the user's (`bitdepth open --profile`):
/// a headless engine beside the window must not share them with it.
pub fn set_profile(dir: PathBuf) {
    let _ = PROFILE.set(dir);
}

/// This computer's Bitdepth settings folder (or `--profile`'s).
#[cfg(not(test))]
pub fn support() -> PathBuf {
    PROFILE
        .get()
        .cloned()
        .unwrap_or_else(|| dirs::support(|v| std::env::var_os(v)))
}

/// Parallel test studios must not share the live app's crash or plugin breadcrumbs.
#[cfg(test)]
pub fn support() -> PathBuf {
    PROFILE.get().cloned().unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "bitdepth-profile-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
    })
}

/// The project's name: its folder's.
pub fn name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The first of `Untitled`, `Untitled 2`, … not yet in `root`.
pub fn untitled(root: &Path) -> PathBuf {
    (1..)
        .map(|n| {
            root.join(if n == 1 {
                "Untitled".to_string()
            } else {
                format!("Untitled {n}")
            })
        })
        .find(|p| !p.exists())
        .expect("some name is free")
}

/// The project in `dir` (an empty one if it has no file yet).
pub fn read(dir: &Path) -> Result<Session, String> {
    let path = dir.join(SESSION);
    match std::fs::read(&path) {
        Ok(b) => Session::parse(&b).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Session {
            next: 1,
            ..Default::default()
        }),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

/// Save `file` as the project in `dir`: the previous save goes to the
/// backups, the new one is written atomically, and the recovery journal
/// (now behind the saved file) is removed.
pub fn write(dir: &Path, file: &Session) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    backup::rotate(dir)?;
    atomic::write(&dir.join(SESSION), &bytes)?;
    recovery::clear(dir);
    Ok(())
}

/// Copy every audio file `file`'s clips play from `from` into `to`, at
/// the same place inside the folder.
pub fn copy_media(file: &Session, from: &Path, to: &Path) -> Result<(), String> {
    let mut names: Vec<&str> = file
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .map(|c| c.file.as_str())
        .filter(|f| !f.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let (src, dest) = (from.join(name), to.join(name));
        if src == dest || dest.exists() {
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not make {}: {e}", parent.display()))?;
        }
        std::fs::copy(&src, &dest).map_err(|e| format!("could not copy {}: {e}", src.display()))?;
    }
    Ok(())
}

/// A fresh, empty folder for a test.
#[cfg(test)]
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bitdepth-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clip, Kind, Track};

    #[test]
    fn untitled_names_count_up() {
        let root = scratch("untitled");
        assert_eq!(untitled(&root), root.join("Untitled"));
        std::fs::create_dir(root.join("Untitled")).unwrap();
        assert_eq!(untitled(&root), root.join("Untitled 2"));
    }

    #[test]
    fn a_project_reads_back_what_was_written_and_media_copies_along() {
        let root = scratch("project-io");
        let (a, b) = (root.join("A"), root.join("B"));
        std::fs::create_dir_all(a.join("Samples/Imported")).unwrap();
        std::fs::write(a.join("Samples/Imported/kick.wav"), b"RIFF").unwrap();
        let mut t = Track::new(1, Kind::Audio, "Drums".into());
        t.clips.push(Clip {
            id: 1,
            name: "kick".into(),
            file: "Samples/Imported/kick.wav".into(),
            start: 4.0,
            offset: 0.0,
            length: 1.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        let file = Session {
            next: 2,
            next_clip: 1,
            tracks: vec![t].into(),
            ..Default::default()
        };
        write(&a, &file).unwrap();
        let back = read(&a).unwrap();
        assert_eq!(back.tracks[0].name, "Drums");
        assert_eq!(back.tracks[0].clips[0].start, 4.0);
        copy_media(&back, &a, &b).unwrap();
        assert_eq!(
            std::fs::read(b.join("Samples/Imported/kick.wav")).unwrap(),
            b"RIFF"
        );
        assert_eq!(read(&root.join("missing")).unwrap().tracks.len(), 0);
    }
}
