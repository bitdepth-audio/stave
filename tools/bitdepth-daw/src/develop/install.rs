//! Installing a fresh build, and the copy Bloom loads it from.
//!
//! The build is installed where every host finds it
//! (`~/Library/Audio/Plug-Ins/VST3`) the way stave-plugins'
//! `fresh_install` does it: the old bundle is removed, then the new one
//! copied, never copied over (a host that has the old binary mapped would
//! have its pages poisoned).
//!
//! A running host cannot load new code from the same path: the old image
//! stays loaded (a Rust dylib does not unload, and the system caches the
//! bundle by its path), so a second open would get the old plugin again.
//! Bloom therefore loads each build from a numbered copy of its own
//! (`BitdepthContour~3.vst3` under Application Support): a new path is a
//! new image. Each reload keeps the old image in memory until Bloom quits;
//! that is the price of reloading in place. The newest few copies are
//! kept; older ones are deleted (their files may still be mapped, which a
//! delete does not disturb).

use std::path::{Path, PathBuf};

/// Numbered copies kept per plugin.
const KEEP: usize = 3;

/// Where a build went.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Installed {
    /// The bundle every host finds.
    pub installed: PathBuf,
    /// The copy this Bloom loads.
    pub loaded: PathBuf,
}

/// Where Bloom keeps development state.
pub fn support() -> PathBuf {
    crate::projects::support().join("Develop")
}

/// The user's VST3 folder.
pub fn vst3_dir() -> PathBuf {
    bitdepth_plugins::user_folder(bitdepth_plugins::Format::Vst3).unwrap_or_default()
}

/// The bundles a development build replaced, by file name: an app update
/// must not put the shipped plugin back over them (see bundled_plugins.rs).
pub fn developed() -> Vec<String> {
    std::fs::read(support().join("installed.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn remember(name: &str) {
    let mut list = developed();
    if !list.iter().any(|n| n == name) {
        list.push(name.to_string());
        let _ = std::fs::create_dir_all(support());
        if let Ok(b) = serde_json::to_vec_pretty(&list) {
            let _ = std::fs::write(support().join("installed.json"), b);
        }
    }
}

/// Install `built` into `into` and make the copy Bloom loads under `copies`.
pub fn install(built: &Path, into: &Path, copies: &Path) -> Result<Installed, String> {
    let name = built
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the build has no bundle name")?;
    if !name.ends_with(".vst3") {
        return Err("only VST3 builds reload in place".into());
    }
    let installed = into.join(name);
    fresh_copy(built, &installed)?;
    remember(name);
    let loaded = copy_for_loading(built, copies)?;
    Ok(Installed { installed, loaded })
}

/// A new numbered copy of `bundle` under `copies`, for Bloom to load.
pub fn copy_for_loading(bundle: &Path, copies: &Path) -> Result<PathBuf, String> {
    let stem = bundle
        .file_stem()
        .and_then(|n| n.to_str())
        .ok_or("the bundle has no name")?;
    if bundle.extension().is_none_or(|e| e != "vst3") {
        return Err("only VST3 plugins reload in place".into());
    }
    std::fs::create_dir_all(copies).map_err(|e| format!("{}: {e}", copies.display()))?;
    let n = numbered(copies, stem).last().map_or(1, |(n, _)| n + 1);
    let loaded = copies.join(format!("{stem}~{n}.vst3"));
    fresh_copy(bundle, &loaded)?;
    #[cfg(not(target_os = "macos"))]
    name_binary_after_bundle(&loaded, stem)?;
    let all = numbered(copies, stem);
    for (_, old) in all.iter().take(all.len().saturating_sub(KEEP)) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(loaded)
}

/// Remove `to`, then copy `from` there (`ditto` keeps the signature).
fn fresh_copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if to.exists() {
        std::fs::remove_dir_all(to)
            .map_err(|e| format!("could not remove {}: {e}", to.display()))?;
    }
    #[cfg(target_os = "macos")]
    let ok = std::process::Command::new("/usr/bin/ditto")
        .arg(from)
        .arg(to)
        .status()
        .map_err(|e| e.to_string())?
        .success();
    // Elsewhere there is no signature to keep: a plain recursive copy.
    #[cfg(not(target_os = "macos"))]
    let ok = copy_tree(from, to).is_ok();
    if ok {
        Ok(())
    } else {
        Err(format!(
            "could not copy {} to {}",
            from.display(),
            to.display()
        ))
    }
}

/// Off macOS a host finds a VST3's library by the bundle's name
/// (`Contents/<arch>-win/<Name>.vst3`, `Contents/<arch>-linux/<Name>.so`),
/// so the copy `<stem>~<n>.vst3` renames the library `<stem>` inside it.
#[cfg(not(target_os = "macos"))]
fn name_binary_after_bundle(bundle: &Path, stem: &str) -> Result<(), String> {
    let name = bundle
        .file_stem()
        .and_then(|n| n.to_str())
        .ok_or("the copy has no name")?;
    let contents = bundle.join("Contents");
    let arches =
        std::fs::read_dir(&contents).map_err(|e| format!("{}: {e}", contents.display()))?;
    for arch in arches.flatten() {
        let Ok(files) = std::fs::read_dir(arch.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.file_stem().and_then(|n| n.to_str()) != Some(stem) {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            let to = path.with_file_name(format!("{name}.{ext}"));
            std::fs::rename(&path, &to).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Copy the directory `from` to `to`, recursively.
#[cfg(not(target_os = "macos"))]
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// `stem`'s numbered copies in `dir`, oldest first.
fn numbered(dir: &Path, stem: &str) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix = format!("{stem}~");
    let mut out: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let n = name
                .strip_prefix(&prefix)?
                .strip_suffix(".vst3")?
                .parse()
                .ok()?;
            Some((n, e.path()))
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_install_makes_a_new_numbered_copy_and_keeps_the_newest() {
        let root = std::env::temp_dir().join(format!("bloom-install-{}", std::process::id()));
        let built = root.join("build/BitdepthTest.vst3");
        std::fs::create_dir_all(built.join("Contents/MacOS")).unwrap();
        std::fs::write(built.join("Contents/MacOS/BitdepthTest"), b"v1").unwrap();
        let (into, copies) = (root.join("VST3"), root.join("loaded"));
        let mut loaded = Vec::new();
        for _ in 0..5 {
            loaded.push(install(&built, &into, &copies).unwrap().loaded);
        }
        assert_eq!(loaded[0].file_name().unwrap(), "BitdepthTest~1.vst3");
        assert_eq!(loaded[4].file_name().unwrap(), "BitdepthTest~5.vst3");
        let left: Vec<u32> = numbered(&copies, "BitdepthTest")
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(left, vec![3, 4, 5]);
        assert_eq!(
            std::fs::read(into.join("BitdepthTest.vst3/Contents/MacOS/BitdepthTest")).unwrap(),
            b"v1"
        );
        assert!(developed().contains(&"BitdepthTest.vst3".to_string()));
        let _ = std::fs::remove_dir_all(root);
    }
}
