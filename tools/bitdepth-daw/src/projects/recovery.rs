//! Crash recovery. While a project has unsaved changes its whole state
//! (plugin states included) is journalled to `<project>/.recovery.json`,
//! on every change and every 30 seconds. A marker file says Bitdepth is
//! running; a clean quit removes it. Finding the marker at launch means
//! the last run crashed, and a journal newer than the saved project is
//! offered back ("Recover unsaved work?").

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::session::{SessionFile, SESSION};

/// The journal, inside the project folder.
pub const FILE: &str = ".recovery.json";
/// Unsaved work is journalled at least this often (plugin knobs turned
/// in their own editors change no session field, so the timer catches them).
pub const EVERY: Duration = Duration::from_secs(30);
/// Changes closer together than this share one journal write (a fader
/// drag changes the session every frame).
pub const SETTLE: Duration = Duration::from_secs(1);

/// When the journal is due.
#[derive(Default)]
pub struct Journal {
    /// The session changed since the last write.
    due: bool,
    last: Option<Instant>,
}

impl Journal {
    pub fn changed(&mut self) {
        self.due = true;
    }

    /// Whether to look now: a change has settled, or the timer ran out
    /// (then plugins are asked for their states, which may be news).
    pub fn ready(&self) -> bool {
        let since = self.last.map_or(Duration::MAX, |t| t.elapsed());
        (self.due && since >= SETTLE) || since >= EVERY
    }

    pub fn written(&mut self) {
        self.due = false;
        self.last = Some(Instant::now());
    }
}

pub fn write(project: &Path, file: &SessionFile) -> Result<(), String> {
    let bytes = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    super::atomic::write(&project.join(FILE), &bytes)
}

/// The project's journal, if it holds work newer than the saved file.
pub fn pending(project: &Path) -> Option<SessionFile> {
    let journal = project.join(FILE);
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(j), Some(saved)) = (modified(&journal), modified(&project.join(SESSION))) {
        if j < saved {
            return None;
        }
    }
    SessionFile::parse(&std::fs::read(journal).ok()?).ok()
}

pub fn clear(project: &Path) {
    let _ = std::fs::remove_file(project.join(FILE));
}

/// The running marker.
pub fn marker() -> PathBuf {
    super::support().join("running")
}

/// Whether `marker` is left from a run that did not quit cleanly; then
/// mark this run.
pub fn crashed_then_mark(marker: &Path) -> bool {
    let crashed = marker.exists();
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker, std::process::id().to_string());
    crashed
}

/// A clean quit.
pub fn unmark(marker: &Path) {
    let _ = std::fs::remove_file(marker);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leftover_marker_means_the_last_run_crashed() {
        let m = crate::projects::scratch("marker").join("running");
        assert!(!crashed_then_mark(&m), "first launch");
        unmark(&m);
        assert!(!crashed_then_mark(&m), "after a clean quit");
        assert!(crashed_then_mark(&m), "the marker was never removed: a crash");
    }

    #[test]
    fn only_a_journal_newer_than_the_saved_file_is_offered() {
        let dir = crate::projects::scratch("recovery");
        assert!(pending(&dir).is_none());
        let file = SessionFile { next: 7, ..Default::default() };
        write(&dir, &file).unwrap();
        assert_eq!(pending(&dir).map(|f| f.next), Some(7), "no saved file yet");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(dir.join(SESSION), b"{}").unwrap();
        assert!(pending(&dir).is_none(), "saved after the journal");
        clear(&dir);
        assert!(!dir.join(FILE).exists());
    }

    #[test]
    fn the_journal_waits_for_a_change_to_settle() {
        let mut j = Journal::default();
        assert!(j.ready(), "never looked");
        j.written();
        assert!(!j.ready());
        j.changed();
        assert!(!j.ready(), "a change moments after the last write waits");
    }
}
