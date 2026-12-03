//! What the updater remembers between runs: whether it checks on its own,
//! when it last checked (it checks at most daily) and a version the user
//! chose to skip.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::version::Version;

/// The least time between automatic checks, seconds.
pub const INTERVAL: u64 = 24 * 60 * 60;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct State {
    /// Check daily without being asked (Settings turns it off).
    #[serde(default = "yes")]
    pub automatic: bool,
    /// The last check, seconds since 1970.
    #[serde(default)]
    pub last_check: Option<u64>,
    /// Not offered again; a later release still is.
    #[serde(default)]
    pub skipped: Option<Version>,
}

fn yes() -> bool {
    true
}

impl Default for State {
    fn default() -> State {
        State {
            automatic: true,
            last_check: None,
            skipped: None,
        }
    }
}

impl State {
    /// The saved state (the default when there is none or it is unreadable:
    /// a damaged file must never stop Bloom starting).
    pub fn load(path: &Path) -> State {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("could not save {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("could not save {}: {e}", path.display()))
    }

    /// Whether an automatic check is due at `now` (seconds since 1970). A
    /// clock set back past the last check counts as due.
    pub fn due(&self, now: u64) -> bool {
        self.automatic
            && self
                .last_check
                .is_none_or(|last| now < last || now - last >= INTERVAL)
    }

    /// Releases at or below this are not offered: the running version, or
    /// the skipped one if that is later.
    pub fn floor(&self, current: &Version) -> Version {
        match &self.skipped {
            Some(s) if s > current => s.clone(),
            _ => current.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_are_daily_and_only_when_automatic() {
        let mut s = State::default();
        assert!(s.due(1_000), "never checked");
        s.last_check = Some(1_000);
        assert!(!s.due(1_000 + INTERVAL - 1));
        assert!(s.due(1_000 + INTERVAL));
        assert!(s.due(500), "the clock went back");
        s.automatic = false;
        assert!(!s.due(1_000 + 10 * INTERVAL));
    }

    #[test]
    fn a_skipped_version_raises_the_floor_only_above_the_running_one() {
        let v = |s: &str| s.parse::<Version>().unwrap();
        let mut s = State {
            skipped: Some(v("0.3.0")),
            ..State::default()
        };
        assert_eq!(s.floor(&v("0.2.0")), v("0.3.0"));
        assert_eq!(s.floor(&v("0.4.0")), v("0.4.0"));
        s.skipped = None;
        assert_eq!(s.floor(&v("0.2.0")), v("0.2.0"));
    }

    #[test]
    fn the_state_round_trips_and_a_damaged_file_reads_as_the_default() {
        let path = std::env::temp_dir().join(format!(
            "bitdepth-update-state-{}/update.json",
            std::process::id()
        ));
        let s = State {
            automatic: false,
            last_check: Some(42),
            skipped: Some("0.2.0".parse().unwrap()),
        };
        s.save(&path).unwrap();
        assert_eq!(State::load(&path), s);
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(State::load(&path), State::default());
        assert_eq!(
            State::load(&path.with_file_name("missing.json")),
            State::default()
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
