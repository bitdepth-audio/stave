//! The appcast: a JSON list of releases, each a DMG with its digest.
//!
//! ```json
//! { "releases": [ {
//!     "version": "0.2.0",
//!     "url": "https://downloads.example/Bitdepth-0.2.0.dmg",
//!     "sha256": "…64 hex digits…",
//!     "size": 41234567,
//!     "minimum_macos": "11.0",
//!     "notes": "What changed, in a sentence or two.",
//!     "date": "2026-11-29"
//! } ] }
//! ```
//!
//! `scripts/ship/appcast.sh` adds a release to it.

use serde::{Deserialize, Serialize};

use crate::version::Version;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Appcast {
    pub releases: Vec<Release>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The DMG.
    pub url: String,
    /// The DMG's SHA-256, lowercase hex.
    pub sha256: String,
    /// The DMG's length in bytes.
    pub size: u64,
    /// The oldest macOS it runs on.
    pub minimum_macos: Version,
    #[serde(default)]
    pub notes: String,
    /// When it was released (YYYY-MM-DD; shown, never compared).
    #[serde(default)]
    pub date: String,
}

impl Appcast {
    pub fn parse(bytes: &[u8]) -> Result<Appcast, String> {
        let cast: Appcast =
            serde_json::from_slice(bytes).map_err(|e| format!("the appcast is not valid: {e}"))?;
        for r in &cast.releases {
            if r.sha256.len() != 64
                || !r
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(format!(
                    "the appcast's {} release has no valid sha256",
                    r.version
                ));
            }
        }
        Ok(cast)
    }

    /// The newest release later than `after` that runs on `macos`.
    pub fn newest(&self, after: &Version, macos: &Version) -> Option<&Release> {
        self.releases
            .iter()
            .filter(|r| r.version > *after && r.minimum_macos <= *macos)
            .max_by(|a, b| a.version.cmp(&b.version))
    }

    /// Add `release`, replacing one of the same version; newest first.
    pub fn add(&mut self, release: Release) {
        self.releases.retain(|r| r.version != release.version);
        self.releases.push(release);
        self.releases.sort_by(|a, b| b.version.cmp(&a.version));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, macos: &str) -> Release {
        Release {
            version: version.parse().unwrap(),
            url: format!("https://example.invalid/Bitdepth-{version}.dmg"),
            sha256: "ab".repeat(32),
            size: 1,
            minimum_macos: macos.parse().unwrap(),
            notes: String::new(),
            date: String::new(),
        }
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn the_newest_later_release_for_this_mac_is_offered() {
        let cast = Appcast {
            releases: vec![
                release("0.2.0", "11.0"),
                release("0.4.0", "15.0"),
                release("0.3.0", "12.0"),
                release("0.1.0", "11.0"),
            ],
        };
        assert_eq!(
            cast.newest(&v("0.1.0"), &v("14.2"))
                .map(|r| r.version.to_string()),
            Some("0.3.0".into()),
            "0.4.0 needs macOS 15"
        );
        assert_eq!(
            cast.newest(&v("0.1.0"), &v("15.1"))
                .map(|r| r.version.to_string()),
            Some("0.4.0".into())
        );
        assert!(
            cast.newest(&v("0.3.0"), &v("14.2")).is_none(),
            "already on the newest this Mac runs"
        );
        assert!(cast.newest(&v("0.1.0"), &v("10.15")).is_none());
    }

    #[test]
    fn a_pre_release_is_offered_over_the_release_before_it_but_not_its_own() {
        let cast = Appcast {
            releases: vec![release("0.2.0-beta.1", "11.0")],
        };
        assert!(cast.newest(&v("0.1.0"), &v("14.0")).is_some());
        assert!(cast.newest(&v("0.2.0"), &v("14.0")).is_none());
    }

    #[test]
    fn an_appcast_parses_and_bad_digests_are_refused() {
        let json = br#"{"releases":[{"version":"0.2.0","url":"https://example.invalid/a.dmg","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size":10,"minimum_macos":"11.0"}]}"#;
        let cast = Appcast::parse(json).unwrap();
        assert_eq!(cast.releases[0].minimum_macos, v("11.0"));
        assert_eq!(cast.releases[0].notes, "");
        let short = String::from_utf8_lossy(json).replace(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "0123",
        );
        assert!(Appcast::parse(short.as_bytes())
            .unwrap_err()
            .contains("sha256"));
        assert!(Appcast::parse(b"{\"releases\":[{\"version\":\"two\"}]}").is_err());
        assert!(Appcast::parse(b"<html>").is_err());
    }

    #[test]
    fn adding_a_release_replaces_its_version_and_keeps_newest_first() {
        let mut cast = Appcast {
            releases: vec![release("0.1.0", "11.0")],
        };
        cast.add(release("0.3.0", "11.0"));
        let mut again = release("0.1.0", "11.0");
        again.size = 99;
        cast.add(again);
        let order: Vec<String> = cast
            .releases
            .iter()
            .map(|r| r.version.to_string())
            .collect();
        assert_eq!(order, ["0.3.0", "0.1.0"]);
        assert_eq!(cast.releases[1].size, 99);
    }
}
