//! Getting a release ready to swap in: download its DMG, check it against
//! the appcast, take the app out next to the installed one (so the swap
//! stays on one volume), and check the new app is Bitdepth, the version
//! promised, and trusted.

use std::path::{Path, PathBuf};

use crate::appcast::Release;
use crate::trust::Trust;
use crate::{bundle, digest, dmg, fetch};

/// A new app waiting beside the installed one.
#[derive(Clone, Debug, PartialEq)]
pub struct Staged {
    pub app: PathBuf,
    pub release: Release,
}

/// Where the new app waits: a hidden folder beside `installed`.
pub fn staging_dir(installed: &Path) -> PathBuf {
    let name = installed.file_stem().unwrap_or_default().to_string_lossy();
    installed.with_file_name(format!(".{name}-update"))
}

/// Download `release` into `cache` and stage its app for `installed`.
pub fn stage(
    release: &Release,
    installed: &Path,
    cache: &Path,
    trust: Trust,
) -> Result<Staged, String> {
    std::fs::create_dir_all(cache)
        .map_err(|e| format!("could not make {}: {e}", cache.display()))?;
    let dmg_path = cache.join(format!("Bloom-{}.dmg", release.version));
    let staged = download_and_extract(release, installed, &dmg_path)
        .and_then(|app| accept(release, installed, app, trust));
    let _ = std::fs::remove_file(&dmg_path);
    if staged.is_err() {
        let _ = std::fs::remove_dir_all(staging_dir(installed));
    }
    staged
}

fn download_and_extract(
    release: &Release,
    installed: &Path,
    dmg_path: &Path,
) -> Result<PathBuf, String> {
    fetch::file(&release.url, dmg_path)?;
    digest::check(dmg_path, release.size, &release.sha256)?;
    let dir = staging_dir(installed);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "Bloom cannot update itself in {}: {e}",
            installed.parent().unwrap_or(installed).display()
        )
    })?;
    dmg::extract_app(dmg_path, &dir)
}

fn accept(
    release: &Release,
    installed: &Path,
    app: PathBuf,
    trust: Trust,
) -> Result<Staged, String> {
    let (want, got) = (bundle::identifier(installed)?, bundle::identifier(&app)?);
    if want != got {
        return Err(format!("the update is {got}, not {want}"));
    }
    let version = bundle::version(&app)?;
    if version != release.version {
        return Err(format!(
            "the update is version {version}; the appcast says {}",
            release.version
        ));
    }
    trust(&app)?;
    Ok(Staged {
        app,
        release: release.clone(),
    })
}
