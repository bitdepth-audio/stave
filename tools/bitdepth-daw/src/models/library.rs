//! Where Bloom looks for amp models, and the listing it makes there:
//! `~/Music/Bitdepth/Captures` (what Capture and the trainer write),
//! `~/Documents/NAM` and `~/Music/NAM` (where NAM users keep theirs),
//! the top of `~/Downloads` (where a model from the web lands), and any
//! folder added to the browser's Amp models place (kept in prefs).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::ir::{folder_irs, IrEntry};
use super::meta::ModelMeta;

/// Folders below a model folder the listing walks into (Downloads: none).
const DEPTH: usize = 4;

/// One folder the listing reads.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Folder {
    pub path: PathBuf,
    /// Folders below it walked into.
    pub depth: usize,
    /// Added by the person (it can be removed); the rest are built in.
    pub added: bool,
}

/// Whether `path` names a model file (`.nam`, `.replica.json`).
pub fn is_model_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().to_ascii_lowercase());
    name.ends_with(".nam") || name.ends_with(".replica.json")
}

/// The folders to read: the built-in ones under `home` (captures at
/// `captures`), then `added` (each once).
pub fn folders(home: &Path, captures: &Path, added: &[PathBuf]) -> Vec<Folder> {
    let mut out = vec![
        Folder {
            path: captures.to_path_buf(),
            depth: DEPTH,
            added: false,
        },
        Folder {
            path: home.join("Documents/NAM"),
            depth: DEPTH,
            added: false,
        },
        Folder {
            path: home.join("Music/NAM"),
            depth: DEPTH,
            added: false,
        },
        Folder {
            path: home.join("Downloads"),
            depth: 0,
            added: false,
        },
    ];
    for a in added {
        if !out.iter().any(|f| f.path == *a) {
            out.push(Folder {
                path: a.clone(),
                depth: DEPTH,
                added: true,
            });
        }
    }
    out
}

/// Every model file in `folders`, described (each file once, by name).
pub fn scan(folders: &[Folder]) -> Vec<ModelMeta> {
    fn walk(dir: &Path, depth: usize, seen: &mut HashSet<PathBuf>, out: &mut Vec<ModelMeta>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for p in read.flatten().map(|e| e.path()) {
            if p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            {
                continue;
            }
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, seen, out);
                }
            } else if is_model_file(&p)
                && seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone()))
            {
                out.push(ModelMeta::read(&p));
            }
        }
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for f in folders {
        walk(&f.path, f.depth, &mut seen, &mut out);
    }
    out.sort_by_cached_key(|m| (m.name.to_lowercase(), m.path.clone()));
    out
}

/// What the Amp models place (and `GET /api/models`) shows.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Listing {
    pub folders: Vec<Folder>,
    pub models: Vec<ModelMeta>,
    /// Short WAV impulse responses found in every model folder.
    pub irs: Vec<IrEntry>,
}

impl Listing {
    /// As `GET /api/models` answers: each model with its browser group and
    /// its one-line detail beside the fields.
    pub fn to_json(&self) -> serde_json::Value {
        let models: Vec<serde_json::Value> = self
            .models
            .iter()
            .map(|m| {
                let mut v = serde_json::to_value(m).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.insert("group".into(), m.group().into());
                    o.insert("detail".into(), m.detail().into());
                }
                v
            })
            .collect();
        serde_json::json!({ "folders": self.folders, "models": models, "irs": self.irs })
    }
}

/// Read every model folder and the responses in them.
pub fn listing(home: &Path, captures: &Path, added: &[PathBuf]) -> Listing {
    let folders = folders(home, captures, added);
    let models = scan(&folders);
    let walk: Vec<_> = folders.iter().map(|f| (f.path.clone(), f.depth)).collect();
    Listing {
        irs: folder_irs(&walk),
        folders,
        models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(path: &Path, name: &str, gear: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let doc = serde_json::json!({"version": "0.5.4", "metadata": {"name": name, "gear_type": gear}, "architecture": "LSTM", "config": {"hidden_size": 16, "num_layers": 1}, "weights": [0.0], "sample_rate": 48000});
        std::fs::write(path, doc.to_string()).unwrap();
    }

    #[test]
    fn the_places_are_read_downloads_only_at_its_top() {
        let home = crate::projects::scratch("models-home");
        let caps = home.join("Music/Bitdepth/Captures");
        model(&caps.join("Mine.replica.json"), "Mine", "");
        model(&home.join("Documents/NAM/Amps/Plexi.nam"), "Plexi", "amp");
        model(&home.join("Downloads/Klon.nam"), "Klon", "pedal");
        model(&home.join("Downloads/zip/Buried.nam"), "Buried", "amp");
        model(&home.join("Elsewhere/Pre.nam"), "Pre", "preamp");
        std::fs::write(home.join("Downloads/notes.txt"), "x").unwrap();
        let added = [home.join("Elsewhere"), home.join("Elsewhere")];
        let l = listing(&home, &caps, &added);
        let names: Vec<(&str, &str)> = l
            .models
            .iter()
            .map(|m| (m.name.as_str(), m.group()))
            .collect();
        assert_eq!(
            names,
            [
                ("Klon", "Pedals"),
                ("Mine", "Other"),
                ("Plexi", "Amps"),
                ("Pre", "Preamps")
            ]
        );
        assert_eq!(
            l.folders.iter().filter(|f| f.added).count(),
            1,
            "a folder added twice is read once"
        );
        assert!(l.irs.is_empty());
        let json = l.to_json();
        assert_eq!(json["models"][0]["group"], "Pedals");
        assert_eq!(json["models"][0]["detail"], "LSTM 16 · 48 kHz");
    }
}
