//! Plugin development settings, kept in this Mac's preferences: where the
//! plugins checkout and the framework checkout are, and where builds run.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Where a plugin build runs.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Builds {
    /// On the build host when the checkout can build there (it is not
    /// linked to a local framework checkout), else on this Mac.
    #[default]
    Auto,
    /// Always on the macOS build host (`scripts/offload.sh macos`).
    Host,
    /// Always on this Mac, under `nice`.
    Local,
}

impl Builds {
    pub const ALL: [Builds; 3] = [Builds::Auto, Builds::Host, Builds::Local];

    pub fn label(self) -> &'static str {
        match self {
            Builds::Auto => "Auto",
            Builds::Host => "Build host",
            Builds::Local => "This Mac",
        }
    }

    pub fn parse(s: &str) -> Option<Builds> {
        Builds::ALL
            .into_iter()
            .find(|b| format!("{b:?}").eq_ignore_ascii_case(s))
    }
}

/// The plugin development settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct DevelopSettings {
    /// The stave-plugins checkout (`None`: `~/projects/stave-plugins`).
    #[serde(default)]
    pub plugins: Option<PathBuf>,
    /// The stave checkout whose tools (`scripts/offload.sh`, the `stave`
    /// command) builds and checks use (`None`: the one Bloom was built
    /// from, else `~/projects/stave`).
    #[serde(default)]
    pub framework: Option<PathBuf>,
    #[serde(default)]
    pub builds: Builds,
    /// Plugin crates pinned as in development (shown first); every crate
    /// the checkout has is developable either way.
    #[serde(default)]
    pub pinned: Vec<String>,
}

impl DevelopSettings {
    pub fn plugins_dir(&self) -> PathBuf {
        self.plugins
            .clone()
            .unwrap_or_else(|| crate::projects::home().join("projects/stave-plugins"))
    }

    pub fn framework_dir(&self) -> PathBuf {
        if let Some(d) = &self.framework {
            return d.clone();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // This crate sits at tools/bitdepth-daw in the framework checkout.
            let built_from = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            if built_from.join("scripts/offload.sh").is_file() {
                return built_from.canonicalize().unwrap_or(built_from);
            }
        }
        crate::projects::home().join("projects/stave")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_places_parse_by_name() {
        assert_eq!(Builds::parse("host"), Some(Builds::Host));
        assert_eq!(Builds::parse("Local"), Some(Builds::Local));
        assert_eq!(Builds::parse("mini"), None);
    }

    #[test]
    fn the_framework_defaults_to_the_checkout_bloom_was_built_from() {
        let d = DevelopSettings::default().framework_dir();
        assert!(d.join("scripts/offload.sh").is_file(), "{}", d.display());
    }
}
