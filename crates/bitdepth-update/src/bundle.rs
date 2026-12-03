//! App bundles: finding the one a program runs from and reading its
//! Info.plist.

use std::path::{Path, PathBuf};

use crate::tool;
use crate::version::Version;

/// The `.app` bundle `exe` runs from (`X.app/Contents/MacOS/X`), if any.
pub fn containing(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let shaped = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app";
    shaped.then(|| app.to_path_buf())
}

/// One string from `app`'s Info.plist.
pub fn info(app: &Path, key: &str) -> Result<String, String> {
    let plist = app.join("Contents/Info.plist");
    tool::text(
        "/usr/bin/plutil",
        &[&"-extract", &key, &"raw", &"-o", &"-", &plist],
    )
    .map_err(|e| format!("{}: no {key}: {e}", app.display()))
}

pub fn identifier(app: &Path) -> Result<String, String> {
    info(app, "CFBundleIdentifier")
}

pub fn version(app: &Path) -> Result<Version, String> {
    info(app, "CFBundleShortVersionString")?.parse()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn the_bundle_is_found_from_its_executable() {
        assert_eq!(
            super::containing(Path::new("/Applications/Bloom.app/Contents/MacOS/Bloom")).as_deref(),
            Some(Path::new("/Applications/Bloom.app"))
        );
        assert!(super::containing(Path::new("/repo/target/release/bitdepth")).is_none());
        assert!(super::containing(Path::new("/x/Contents/MacOS/Bloom")).is_none());
    }
}
