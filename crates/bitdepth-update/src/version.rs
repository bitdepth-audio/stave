//! Release versions: `MAJOR.MINOR.PATCH` with an optional `-pre.release`
//! tag, ordered as semver orders them (a pre-release sorts before its
//! release, numeric tags before words). Missing parts read as 0, so a
//! macOS version such as `11.0` parses too; `+build` metadata is ignored.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<Tag>,
}

/// One dot-separated part of a pre-release tag. Numbers sort before
/// words (the variant order), as semver says.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tag {
    Number(u64),
    Word(String),
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Version {
        Version {
            core: [major, minor, patch],
            pre: Vec::new(),
        }
    }
}

impl FromStr for Version {
    type Err = String;

    fn from_str(s: &str) -> Result<Version, String> {
        let bad = || format!("`{s}` is not a version (expected MAJOR.MINOR.PATCH)");
        let text = s.trim().trim_start_matches('v');
        let text = text.split('+').next().unwrap_or_default();
        let (core_text, pre_text) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let parts: Vec<&str> = core_text.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return Err(bad());
        }
        let mut core = [0; 3];
        for (slot, part) in core.iter_mut().zip(&parts) {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            *slot = part.parse().map_err(|_| bad())?;
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_text {
            for tag in p.split('.') {
                if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(bad());
                }
                pre.push(if tag.bytes().all(|b| b.is_ascii_digit()) {
                    Tag::Number(tag.parse().map_err(|_| bad())?)
                } else {
                    Tag::Word(tag.to_string())
                });
            }
        }
        Ok(Version { core, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Version) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Version) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.core;
        write!(f, "{a}.{b}.{c}")?;
        for (i, tag) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match tag {
                Tag::Number(n) => write!(f, "{n}")?,
                Tag::Word(w) => f.write_str(w)?,
            }
        }
        Ok(())
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Version, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn versions_order_as_semver_does() {
        let ordered = [
            "0.0.1",
            "0.1.0-alpha",
            "0.1.0-alpha.1",
            "0.1.0-alpha.beta",
            "0.1.0-beta",
            "0.1.0-beta.2",
            "0.1.0-beta.11",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.1",
            "0.2.0",
            "1.0.0",
            "10.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn short_forms_build_metadata_and_a_leading_v_read_as_expected() {
        assert_eq!(v("11.0"), Version::new(11, 0, 0));
        assert_eq!(v("14"), Version::new(14, 0, 0));
        assert_eq!(v("v1.2.3+abc"), Version::new(1, 2, 3));
        assert_eq!(v("1.2.3-rc.1").to_string(), "1.2.3-rc.1");
        assert_eq!(v("11.0").to_string(), "11.0.0");
    }

    #[test]
    fn malformed_versions_are_refused() {
        for bad in [
            "",
            "1..2",
            "1.2.3.4",
            "a.b.c",
            "1.2.x",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3-ü",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_round_trip_through_json_as_strings() {
        let json = serde_json::to_string(&v("0.3.0-beta.1")).unwrap();
        assert_eq!(json, "\"0.3.0-beta.1\"");
        assert_eq!(
            serde_json::from_str::<Version>(&json).unwrap(),
            v("0.3.0-beta.1")
        );
        assert!(serde_json::from_str::<Version>("\"nope\"").is_err());
    }
}
