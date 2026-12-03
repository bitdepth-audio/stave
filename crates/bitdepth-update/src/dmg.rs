//! Taking the app out of a downloaded DMG: mount it read-only and
//! hidden from Finder, copy the one `.app` at its top with `ditto` (which
//! keeps signatures, extended attributes and symlinks), unmount.

use std::path::{Path, PathBuf};

use crate::tool;

/// Copy the DMG's app into `dest_dir`; returns the copy's path.
pub fn extract_app(dmg: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let mount = dest_dir.join(".mount");
    std::fs::create_dir_all(&mount)
        .map_err(|e| format!("could not make {}: {e}", mount.display()))?;
    tool::run(
        "/usr/bin/hdiutil",
        &[
            &"attach",
            &"-nobrowse",
            &"-readonly",
            &"-noautoopen",
            &"-mountpoint",
            &mount,
            &dmg,
        ],
    )
    .map_err(|e| format!("could not open the update's disk image: {e}"))?;
    let copied = copy_app(&mount, dest_dir);
    let detached = tool::run("/usr/bin/hdiutil", &[&"detach", &mount])
        .or_else(|_| tool::run("/usr/bin/hdiutil", &[&"detach", &"-force", &mount]));
    let _ = std::fs::remove_dir(&mount);
    let app = copied?;
    detached.map_err(|e| format!("could not close the update's disk image: {e}"))?;
    Ok(app)
}

fn copy_app(volume: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(volume).map_err(|e| format!("{}: {e}", volume.display()))?;
    let mut apps: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "app") && !p.is_symlink())
        .collect();
    if apps.len() != 1 {
        return Err(format!(
            "the update's disk image holds {} apps; expected one",
            apps.len()
        ));
    }
    let src = apps.remove(0);
    let dest = dest_dir.join(src.file_name().unwrap_or_default());
    tool::run("/usr/bin/ditto", &[&src, &dest])?;
    Ok(dest)
}
