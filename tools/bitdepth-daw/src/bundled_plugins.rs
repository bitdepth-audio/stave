//! The Bitdepth plugins that ship with Bloom, installed for the user at
//! launch so Bloom and their other DAWs find them: inside Bloom.app
//! (`Contents/Resources/Plugins/{VST3,CLAP}`) on macOS, in the `Plugins`
//! folder beside the program in the Windows zip and the Linux tarball. A
//! plugin is copied when it is missing or differs from the one shipped,
//! so an updated Bloom updates its plugins too. A plugin a development
//! build replaced (Develop's Rebuild & reload) is left alone. Without a
//! shipped `Plugins` folder (a development build) there is nothing to
//! install.
//!
//! Their factory presets (`Plugins/Presets/<bundle>/<Vendor>/<Plugin>/`,
//! `.vstpreset` files) go into the user's VST3 preset folder, where VST3
//! hosts and the plugins' CLAP preset discovery look. A preset already
//! there is never replaced: it may be one the person saved over it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use mac as os;
#[cfg(not(target_os = "macos"))]
use other as os;

/// Where a shipped Bloom whose program is `exe` keeps its plugins.
pub fn shipped_beside(exe: &Path) -> Option<PathBuf> {
    os::shipped(exe.parent()?)
}

/// The shipped plugins folder, if this program is a shipped Bloom.
fn bundled() -> Option<PathBuf> {
    let dir = shipped_beside(&std::env::current_exe().ok()?)?;
    dir.is_dir().then_some(dir)
}

/// Install the shipped plugins into the user's plugin folders; returns how
/// many were copied (0 when all were current or this is not a shipped Bloom).
pub fn install() -> Result<usize, String> {
    let Some(src) = bundled() else { return Ok(0) };
    let mut copied = 0;
    let developed = crate::develop::install::developed();
    use bitdepth_plugins::Format;
    for (kind, format) in [("VST3", Format::Vst3), ("CLAP", Format::Clap)] {
        let Ok(entries) = std::fs::read_dir(src.join(kind)) else {
            continue;
        };
        let dest_dir = bitdepth_plugins::user_folder(format).ok_or("no home folder")?;
        std::fs::create_dir_all(&dest_dir).map_err(|e| format!("{}: {e}", dest_dir.display()))?;
        for entry in entries.flatten() {
            let from = entry.path();
            let to = dest_dir.join(entry.file_name());
            if developed
                .iter()
                .any(|d| *d == entry.file_name().to_string_lossy())
            {
                continue;
            }
            if to.exists() && os::version(&to) == os::version(&from) && os::version(&from).is_some()
            {
                continue;
            }
            os::copy(&from, &to).map_err(|e| {
                format!(
                    "could not install {}: {e}",
                    entry.file_name().to_string_lossy()
                )
            })?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Install the shipped factory presets into the user's VST3 preset
/// folder; returns how many files were copied.
pub fn install_presets() -> Result<usize, String> {
    let Some(src) = bundled() else { return Ok(0) };
    let src = src.join("Presets");
    if !src.is_dir() {
        return Ok(0);
    }
    let root = user_preset_root(|v| std::env::var_os(v)).ok_or("no home folder")?;
    copy_presets(&src, &root).map_err(|e| format!("{}: {e}", root.display()))
}

/// The user's VST3 preset folder: `~/Library/Audio/Presets` (macOS),
/// `Documents/VST3 Presets` (Windows), `~/.vst3/presets` (Linux), as
/// stave-clap's preset discovery reads it.
pub fn user_preset_root(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(PathBuf::from(var("HOME")?).join("Library/Audio/Presets"))
    } else if cfg!(windows) {
        Some(PathBuf::from(var("USERPROFILE")?).join("Documents/VST3 Presets"))
    } else {
        Some(PathBuf::from(var("HOME")?).join(".vst3/presets"))
    }
}

/// Each `<bundle>/<Vendor>/<Plugin>/<Preset>.vstpreset` under `src` to
/// `<root>/<Vendor>/<Plugin>/<Preset>.vstpreset`, unless a file is there
/// already; returns how many were copied.
pub fn copy_presets(src: &Path, root: &Path) -> std::io::Result<usize> {
    let mut copied = 0;
    for bundle in std::fs::read_dir(src)?.flatten() {
        if bundle.path().is_dir() {
            copied += copy_missing(&bundle.path(), root)?;
        }
    }
    Ok(copied)
}

fn copy_missing(from: &Path, to: &Path) -> std::io::Result<usize> {
    let mut copied = 0;
    for entry in std::fs::read_dir(from)?.flatten() {
        let (path, dest) = (entry.path(), to.join(entry.file_name()));
        if path.is_dir() {
            copied += copy_missing(&path, &dest)?;
        } else if path.extension().is_some_and(|e| e == "vstpreset") && !dest.exists() {
            std::fs::create_dir_all(to)?;
            std::fs::copy(&path, &dest)?;
            copied += 1;
        }
    }
    Ok(copied)
}

#[cfg(test)]
#[path = "bundled_plugins_test.rs"]
mod bundled_plugins_test;

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// `Bloom.app/Contents/Resources/Plugins`, from `Contents/MacOS`.
    pub fn shipped(exe_dir: &Path) -> Option<PathBuf> {
        Some(exe_dir.parent()?.join("Resources/Plugins"))
    }

    /// A bundle's `CFBundleVersion` (and short version), to tell copies apart.
    pub fn version(bundle: &Path) -> Option<String> {
        let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
        let grab = |key: &str| {
            plist
                .split(&format!("<key>{key}</key>"))
                .nth(1)?
                .split("<string>")
                .nth(1)?
                .split("</string>")
                .next()
                .map(str::to_string)
        };
        Some(format!(
            "{}-{}",
            grab("CFBundleShortVersionString").unwrap_or_default(),
            grab("CFBundleVersion").unwrap_or_default()
        ))
    }

    /// Replace `to` with `from`; `ditto` keeps the bundle's code signature intact.
    pub fn copy(from: &Path, to: &Path) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(to);
        let ok = Command::new("/usr/bin/ditto")
            .arg(from)
            .arg(to)
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if ok {
            Ok(())
        } else {
            Err("ditto failed".into())
        }
    }
}

/// Windows and Linux: a VST3 is a folder (`Contents/<arch>-win/<Name>.vst3`,
/// `Contents/<arch>-linux/<Name>.so`) and a CLAP is the library itself,
/// neither with a version a host reads without loading it, so a copy is
/// told apart by its files: each one's path, length and modification time,
/// which `copy` carries over from the shipped one.
#[cfg(not(target_os = "macos"))]
mod other {
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// `Plugins` beside the program.
    pub fn shipped(exe_dir: &Path) -> Option<PathBuf> {
        Some(exe_dir.join("Plugins"))
    }

    /// Every file under `path` (or `path` itself), with its length and
    /// modification time, in a fixed order.
    pub fn version(path: &Path) -> Option<String> {
        let mut files = Vec::new();
        walk(path, Path::new(""), &mut files).ok()?;
        files.sort();
        Some(files.join("\n"))
    }

    fn walk(path: &Path, rel: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
        let meta = std::fs::metadata(path)?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                walk(&entry.path(), &rel.join(entry.file_name()), out)?;
            }
        } else {
            let modified = meta
                .modified()?
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default();
            out.push(format!(
                "{} {} {}",
                rel.display(),
                meta.len(),
                modified.as_nanos()
            ));
        }
        Ok(())
    }

    /// Replace `to` with a copy of `from` whose files keep their
    /// modification times (so [`version`] reads the two as one).
    pub fn copy(from: &Path, to: &Path) -> Result<(), String> {
        if to.is_dir() {
            std::fs::remove_dir_all(to)
        } else {
            std::fs::remove_file(to)
        }
        .or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        })
        .map_err(|e| format!("{}: {e}", to.display()))?;
        copy_tree(from, to).map_err(|e| format!("{} → {}: {e}", from.display(), to.display()))
    }

    fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        if from.is_dir() {
            std::fs::create_dir_all(to)?;
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                copy_tree(&entry.path(), &to.join(entry.file_name()))?;
            }
            return Ok(());
        }
        std::fs::copy(from, to)?;
        let modified = std::fs::metadata(from)?.modified()?;
        std::fs::File::options()
            .write(true)
            .open(to)?
            .set_modified(modified)
    }
}
