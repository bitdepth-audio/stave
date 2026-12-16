//! Rolling backups, as Ableton keeps them: before each save the project
//! file as it was is copied into `<project>/Backup/`, named by the local
//! time it is set aside (`session [2026-11-29 142233.120].json`), and only
//! the newest `KEEP` stay.

use std::path::{Path, PathBuf};

use crate::session::SESSION;

/// The folder backups go in, inside the project.
pub const FOLDER: &str = "Backup";
/// Backups kept (Ableton keeps ten).
pub const KEEP: usize = 10;

/// Set the project's current file aside (if it has one), then drop the
/// oldest backups beyond `KEEP`.
pub fn rotate(project: &Path) -> Result<(), String> {
    let current = project.join(SESSION);
    if !current.exists() {
        return Ok(());
    }
    let dir = project.join(FOLDER);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let bytes = std::fs::read(&current)
        .map_err(|e| format!("could not read {}: {e}", current.display()))?;
    super::atomic::write(&dir.join(format!("session [{}].json", stamp())), &bytes)?;
    let backups = list(project);
    for old in backups.iter().take(backups.len().saturating_sub(KEEP)) {
        std::fs::remove_file(old)
            .map_err(|e| format!("could not remove {}: {e}", old.display()))?;
    }
    Ok(())
}

/// The project's backups, oldest first (their names sort by time).
pub fn list(project: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(project.join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("session [") && n.ends_with("].json"))
        })
        .collect();
    out.sort();
    out
}

/// The local time now as "2026-11-29 142233.120".
#[cfg(unix)]
pub(crate) fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    // SAFETY: localtime_r fills the tm it is given from a valid time_t; zeroed is a valid tm.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02} {:02}{:02}{:02}.{:03}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        now.subsec_millis()
    )
}

/// The local time now as "2026-11-29 142233.120".
#[cfg(windows)]
pub(crate) fn stamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime fills the SYSTEMTIME it is given; zeroed is a valid one.
    let t = unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02} {:02}{:02}{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn stamp() -> String {
    "web-session".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stamp_is_a_date_and_a_time_of_day_that_sort_as_text() {
        let s = stamp();
        let shape: String = s
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "0000-00-00 000000.000", "{s}");
        let field = |r: std::ops::Range<usize>| s[r].parse::<u32>().unwrap();
        assert!(field(0..4) >= 2026 && (1..=12).contains(&field(5..7)) && field(11..13) < 24);
        // Local time, not UTC: within a day of the clock, and on the same
        // minute boundary as it for every time zone (offsets are whole
        // quarter hours).
        let utc_minute = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            / 60
            % 15;
        let local_minute = u64::from(field(13..15)) % 15;
        assert!(
            local_minute == utc_minute || local_minute == (utc_minute + 14) % 15,
            "{s}"
        );
    }

    #[test]
    fn only_the_newest_ten_saves_are_kept() {
        let dir = crate::projects::scratch("backup");
        assert!(rotate(&dir).is_ok(), "nothing to back up yet is fine");
        assert!(list(&dir).is_empty());
        for i in 0..13 {
            std::fs::write(dir.join(SESSION), format!("save {i}")).unwrap();
            rotate(&dir).unwrap();
            // Names carry milliseconds; keep them apart.
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let kept = list(&dir);
        assert_eq!(kept.len(), KEEP);
        assert_eq!(
            std::fs::read_to_string(kept.first().unwrap()).unwrap(),
            "save 3"
        );
        assert_eq!(
            std::fs::read_to_string(kept.last().unwrap()).unwrap(),
            "save 12"
        );
    }
}
