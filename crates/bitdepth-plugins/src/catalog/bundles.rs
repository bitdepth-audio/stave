//! Finding plugins in a folder they are installed in.

use std::path::{Path, PathBuf};

/// Every plugin with extension `ext` under `dir`, descending into plain
/// folders (vendors group plugins in subfolders) but never into a bundle.
/// A missing or unreadable folder has none.
pub fn find(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(dir, ext, &mut out);
    out.sort();
    out
}

/// On macOS a plugin is always a bundle folder.
#[cfg(target_os = "macos")]
fn is_plugin(path: &Path) -> bool {
    path.is_dir()
}

/// Elsewhere it is a bundle folder (VST3) or the library itself: a
/// `.clap` is a single file, and so is an older Windows `.vst3`.
#[cfg(not(target_os = "macos"))]
fn is_plugin(path: &Path) -> bool {
    path.exists()
}

fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            if is_plugin(&path) {
                out.push(path);
            }
        } else if path.is_dir() {
            walk(&path, ext, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bitdepth-bundles-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bundles_are_found_in_vendor_folders_and_never_entered() {
        let dir = scratch("folders");
        let inner = dir
            .join("Vendor")
            .join("A.vst3")
            .join("Contents")
            .join("x86_64-win");
        std::fs::create_dir_all(&inner).unwrap();
        // The bundle's own binary carries the extension too: it is not a second plugin.
        std::fs::write(inner.join("A.vst3"), b"").unwrap();
        std::fs::create_dir_all(dir.join("B.VST3")).unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        assert_eq!(
            find(&dir, "vst3"),
            vec![dir.join("B.VST3"), dir.join("Vendor").join("A.vst3")]
        );
        assert!(find(&dir.join("missing"), "vst3").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_single_file_plugin_is_found() {
        let dir = scratch("files");
        std::fs::write(dir.join("Tilt.clap"), b"").unwrap();
        std::fs::write(dir.join("Old.vst3"), b"").unwrap();
        assert_eq!(find(&dir, "clap"), vec![dir.join("Tilt.clap")]);
        assert_eq!(find(&dir, "vst3"), vec![dir.join("Old.vst3")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_stray_file_is_not_a_bundle() {
        let dir = scratch("files");
        std::fs::write(dir.join("Tilt.clap"), b"").unwrap();
        assert!(find(&dir, "clap").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
