//! The Bitdepth plugins that ship inside Bloom.app
//! (`Contents/Resources/Plugins/{VST3,CLAP}`), installed for the user at
//! launch so Bloom and their other DAWs find them. A plugin is copied
//! when it is missing or differs from the one in the app (by its bundle
//! version), so an updated Bloom updates its plugins too. A plugin a
//! development build replaced (Develop's Rebuild & reload) is left alone.
//! Outside an app bundle (a development build) there is nothing to install.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The plugins folder inside the running app, if it is an app bundle.
fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?.join("Resources/Plugins");
    dir.is_dir().then_some(dir)
}

/// A bundle's `CFBundleVersion` (and short version), to tell copies apart.
fn version(bundle: &Path) -> Option<String> {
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

/// Install the app's plugins into the user's plugin folders; returns how
/// many were copied (0 when all were current or this is not an app).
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
            if to.exists() && version(&to) == version(&from) && version(&from).is_some() {
                continue;
            }
            // `ditto` keeps the bundle's code signature intact.
            let _ = std::fs::remove_dir_all(&to);
            let ok = Command::new("/usr/bin/ditto")
                .arg(&from)
                .arg(&to)
                .status()
                .map_err(|e| e.to_string())?
                .success();
            if !ok {
                return Err(format!(
                    "could not install {}",
                    entry.file_name().to_string_lossy()
                ));
            }
            copied += 1;
        }
    }
    Ok(copied)
}
