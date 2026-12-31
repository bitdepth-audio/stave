//! What the browser lists: its places (the project's own audio, hardware
//! captures, the sample library folders, the installed plugins) and the
//! audio files and folders inside them. Hidden files and macOS's `._`
//! sidecars (thousands of them on exFAT drives) are skipped.

use std::path::{Path, PathBuf};

use crate::projects::decode::is_audio;

/// A place in the browser's sidebar.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Folder {
        name: String,
        path: PathBuf,
    },
    /// Amp models (`.nam`, `.replica.json`) and impulse responses.
    Models,
    /// VST3 and compatible VST2 replacement presets.
    Presets,
    Plugins,
}

impl Place {
    pub fn name(&self) -> &str {
        match self {
            Place::Folder { name, .. } => name,
            Place::Models => "Amp models",
            Place::Presets => "Presets",
            Place::Plugins => "Plugins",
        }
    }
}

/// A file or folder in a listing.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

/// The library folders to show by default: the ones of the usual places
/// that exist on this Mac (a "Sample Library" on any mounted drive, in
/// `~/Music`, and `~/Music/MIDI Library`).
pub fn default_roots(home: &Path, volumes: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(volumes)
        .into_iter()
        .flatten()
        .flatten()
        .map(|v| v.path().join("Sample Library"))
        .collect();
    found.sort();
    found.push(home.join("Music/Sample Library"));
    found.push(home.join("Music/MIDI Library"));
    found.retain(|p| p.is_dir());
    found
}

/// The sidebar: the project, captures, amp models, each library folder, plugins.
pub fn places(project: &Path, captures: &Path, roots: &[PathBuf]) -> Vec<Place> {
    let mut out = vec![
        Place::Folder {
            name: "Project Samples".into(),
            path: project.to_path_buf(),
        },
        Place::Folder {
            name: "Captures".into(),
            path: captures.to_path_buf(),
        },
        Place::Models,
        Place::Presets,
    ];
    for r in roots {
        out.push(Place::Folder {
            name: r.file_name().map_or_else(
                || r.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            path: r.clone(),
        });
    }
    out.push(Place::Plugins);
    out
}

fn shown(name: &str) -> bool {
    !name.starts_with('.') && !name.starts_with("._")
}

/// A folder's subfolders, then its audio files, each by name.
pub fn list(dir: &Path) -> Vec<Entry> {
    let mut out: Vec<Entry> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let path = e.path();
            let dir = path.is_dir();
            (shown(&name) && (dir || is_audio(&path))).then_some(Entry { name, path, dir })
        })
        .collect();
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Every audio file under `root`, at any depth, by path (any case).
pub fn walk(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in list(&dir) {
            if e.dir {
                stack.push(e.path);
            } else {
                out.push(e);
            }
        }
    }
    out.sort_by_cached_key(|e| e.path.to_string_lossy().to_lowercase());
    out
}

/// Whether `text` holds every word of `query` (any case, any order).
pub fn matches(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query
        .split_whitespace()
        .all(|w| text.contains(&w.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"").unwrap();
    }

    #[test]
    fn listings_show_folders_then_audio_and_skip_sidecars() {
        let root = crate::projects::scratch("browser-list");
        touch(&root.join("Drums/Kick 1.wav"));
        touch(&root.join("Drums/._Kick 1.wav"));
        touch(&root.join("Drums/Loops/Break 120.aif"));
        touch(&root.join("bass.mp3"));
        touch(&root.join("notes.txt"));
        touch(&root.join(".DS_Store"));
        let names: Vec<String> = list(&root).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Drums", "bass.mp3"]);
        let all: Vec<String> = walk(&root).into_iter().map(|e| e.name).collect();
        assert_eq!(all, ["bass.mp3", "Kick 1.wav", "Break 120.aif"]);
    }

    #[test]
    fn places_include_the_library_roots_that_exist() {
        let home = crate::projects::scratch("browser-home");
        let volumes = home.join("Volumes");
        std::fs::create_dir_all(volumes.join("X8/Sample Library")).unwrap();
        std::fs::create_dir_all(volumes.join("Backup")).unwrap();
        std::fs::create_dir_all(home.join("Music/MIDI Library")).unwrap();
        let roots = default_roots(&home, &volumes);
        assert_eq!(
            roots,
            [
                volumes.join("X8/Sample Library"),
                home.join("Music/MIDI Library")
            ]
        );
        let names: Vec<String> = places(&home.join("Song"), &home.join("Captures"), &roots)
            .iter()
            .map(|p| p.name().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "Project Samples",
                "Captures",
                "Amp models",
                "Presets",
                "Sample Library",
                "MIDI Library",
                "Plugins"
            ]
        );
    }

    #[test]
    fn search_matches_every_word_in_any_case() {
        assert!(matches("Drums/Kick 808 Long.wav", "kick long"));
        assert!(!matches("Drums/Snare.wav", "kick"));
        assert!(matches("anything", ""));
    }
}
