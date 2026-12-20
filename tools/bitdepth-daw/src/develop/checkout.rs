//! The stave-plugins checkout: its plugin crates, the bundle each one
//! builds (the naming `scripts/lib/bundle-common.sh` uses), and whether
//! it can build on another machine.

use std::path::{Path, PathBuf};

/// A plugin crate in the checkout.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PluginCrate {
    /// The cargo package (`stave-contour-vst3`).
    pub krate: String,
    /// Its folder under `plugins/`.
    pub dir: PathBuf,
    /// The bundle it builds, without extension (`BitdepthContour`).
    pub bundle: String,
}

/// The checkout at `root`.
#[derive(Clone, Debug)]
pub struct Checkout {
    pub root: PathBuf,
}

impl Checkout {
    pub fn new(root: PathBuf) -> Checkout {
        Checkout { root }
    }

    /// It looks like a stave-plugins checkout (it has the bundle script).
    pub fn exists(&self) -> bool {
        self.root.join("scripts/lib/bundle-common.sh").is_file()
            && self.root.join("plugins").is_dir()
    }

    /// Every plugin crate, by folder name.
    pub fn crates(&self) -> Vec<PluginCrate> {
        let Ok(entries) = std::fs::read_dir(self.root.join("plugins")) else {
            return Vec::new();
        };
        let mut out: Vec<PluginCrate> = entries
            .flatten()
            .filter_map(|e| {
                let dir = e.path();
                let krate = package_name(&std::fs::read_to_string(dir.join("Cargo.toml")).ok()?)?;
                Some(PluginCrate {
                    bundle: bundle_name(&krate),
                    krate,
                    dir,
                })
            })
            .collect();
        out.sort_by(|a, b| a.dir.cmp(&b.dir));
        out
    }

    /// The crate that builds the bundle at `plugin` (an insert's plugin
    /// id: an installed bundle's path), matched by bundle name.
    pub fn crate_for(&self, plugin: &str) -> Option<PluginCrate> {
        let stem = Path::new(plugin).file_stem()?.to_str()?;
        // A reloaded insert loads a numbered copy (`BitdepthContour~3`).
        let stem = stem.split('~').next().unwrap_or(stem);
        self.crates().into_iter().find(|c| c.bundle == stem)
    }

    /// Why the checkout cannot build on another machine, if it cannot:
    /// `scripts/link-framework.sh` patches the framework to a local path
    /// the build host does not have.
    pub fn linked(&self) -> Option<String> {
        let toml = std::fs::read_to_string(self.root.join("Cargo.toml")).ok()?;
        linked_to(&toml).map(|path| format!("the checkout builds against the local framework at {path} (scripts/link-framework.sh)"))
    }
}

/// The `name` in a Cargo.toml's `[package]` section.
fn package_name(toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package {
            if let Some(v) = line
                .strip_prefix("name")
                .map(str::trim_start)
                .and_then(|r| r.strip_prefix('='))
            {
                return Some(v.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

/// The local path a `[patch."…stave"]` section points the framework at.
fn linked_to(toml: &str) -> Option<String> {
    let mut in_patch = false;
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_patch = line.starts_with("[patch.") && line.contains("stave");
        } else if in_patch && !line.starts_with('#') {
            if let Some(rest) = line.split("path").nth(1) {
                return rest.split('"').nth(1).map(str::to_string);
            }
        }
    }
    None
}

/// A crate's bundle name under the public brand, as `bundle_name` in
/// stave-plugins' `scripts/lib/bundle-common.sh` makes it:
/// `stave-multiband-comp-vst3` → `BitdepthMultibandComp`.
pub fn bundle_name(krate: &str) -> String {
    let base = krate.strip_suffix("-vst3").unwrap_or(krate);
    let base = base.strip_prefix("stave-").unwrap_or(base);
    format!("bitdepth-{base}")
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_names_follow_the_bundle_script() {
        assert_eq!(bundle_name("stave-contour-vst3"), "BitdepthContour");
        assert_eq!(
            bundle_name("stave-multiband-comp-vst3"),
            "BitdepthMultibandComp"
        );
        assert_eq!(bundle_name("stave-eddy"), "BitdepthEddy");
    }

    #[test]
    fn the_package_name_is_read_from_its_section() {
        let toml = "[lib]\nname = \"wrong\"\n\n[package]\nname = \"stave-halo-vst3\"\nversion = \"0.0.1\"\n";
        assert_eq!(package_name(toml).as_deref(), Some("stave-halo-vst3"));
    }

    #[test]
    fn a_linked_checkout_is_seen() {
        let pinned = "[workspace.dependencies]\nstave = { git = \"https://github.com/bitdepth-audio/stave\", tag = \"v0.5.0\" }\n";
        assert_eq!(linked_to(pinned), None);
        let linked = format!("{pinned}\n[patch.\"https://github.com/bitdepth-audio/stave\"]\nstave = {{ path = \"../stave/crates/stave\" }}\n");
        assert_eq!(linked_to(&linked).as_deref(), Some("../stave/crates/stave"));
    }

    #[test]
    fn an_insert_finds_its_crate_by_bundle_name() {
        let root = std::env::temp_dir().join(format!("bloom-checkout-{}", std::process::id()));
        let dir = root.join("plugins/contour");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"stave-contour-vst3\"\n",
        )
        .unwrap();
        let c = Checkout::new(root.clone());
        let found = c
            .crate_for("Library/Audio/Plug-Ins/VST3/BitdepthContour.vst3")
            .map(|c| c.krate);
        assert_eq!(found.as_deref(), Some("stave-contour-vst3"));
        assert_eq!(
            c.crate_for("/x/BitdepthContour~4.vst3")
                .map(|c| c.bundle)
                .as_deref(),
            Some("BitdepthContour")
        );
        assert_eq!(c.crate_for("/x/FabFilter Pro-Q 3.vst3"), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
