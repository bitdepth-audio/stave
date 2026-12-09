//! Finding bundles in a Plug-Ins folder.

use std::path::{Path, PathBuf};

/// Every bundle with extension `ext` under `dir`, descending into plain
/// folders (vendors group bundles in subfolders) but never into a bundle.
/// A missing or unreadable folder has none.
pub fn find(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(dir, ext, &mut out);
    out
}

fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        } else {
            walk(&path, ext, out);
        }
    }
}
