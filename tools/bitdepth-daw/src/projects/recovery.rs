//! Crash recovery. While a project has unsaved changes its whole state
//! (plugin states included) is journalled to `<project>/.recovery.json`,
//! on every change and every 30 seconds. A marker file says Bitdepth is
//! running; a clean quit removes it. Finding the marker at launch means
//! the last run crashed, and a journal newer than the saved project is
//! offered back ("Recover unsaved work?").

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::Instant;

use crate::session::{Session, SESSION};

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

pub fn write(project: &Path, file: &Session) -> Result<(), String> {
    let mut journals = journals();
    journals
        .entry(project.to_path_buf())
        .or_default()
        .generation += 1;
    store(project, file)
}

/// Where a journal goes when the project folder will not take it (a full
/// or unplugged disk at quit): the app's support folder, named after the
/// project, so the work is not lost.
pub fn fallback(support: &Path, project: &Path) -> PathBuf {
    let name = project
        .file_name()
        .map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
    support.join("Recovery").join(format!("{name}.json"))
}

/// Write `file`'s journal into the project, or failing that into
/// [`fallback`]; the error says where it went or why neither worked.
pub fn write_or_fallback(project: &Path, support: &Path, file: &Session) -> Result<(), String> {
    let Err(first) = write(project, file) else {
        return Ok(());
    };
    let to = fallback(support, project);
    let bytes = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    let kept = to
        .parent()
        .map_or(Ok(()), |d| {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())
        })
        .and_then(|()| super::atomic::write(&to, &bytes));
    match kept {
        Ok(()) => Err(format!(
            "{first}; unsaved work was kept in {}",
            to.display()
        )),
        Err(second) => Err(format!(
            "{first}; and the fallback {} failed too: {second}",
            to.display()
        )),
    }
}

fn store(project: &Path, file: &Session) -> Result<(), String> {
    let bytes = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    super::atomic::write(&project.join(FILE), &bytes)
}

/// Per project folder: its journal's ordering state.
#[derive(Default)]
struct JournalState {
    /// Bumped by every synchronous write and clear: a background write
    /// snapshotted before one of them is older than the file and is dropped.
    generation: u64,
    /// A background write is in flight.
    writing: bool,
}

/// Journal state by project folder. Held while a journal is written or
/// cleared, so those happen one at a time.
static JOURNALS: Mutex<Option<HashMap<PathBuf, JournalState>>> = Mutex::new(None);
/// The last background write's failure, for the window to show.
static FAILED: Mutex<Option<String>> = Mutex::new(None);

struct Journals(std::sync::MutexGuard<'static, Option<HashMap<PathBuf, JournalState>>>);

impl std::ops::Deref for Journals {
    type Target = HashMap<PathBuf, JournalState>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("initialised in journals()")
    }
}

impl std::ops::DerefMut for Journals {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("initialised in journals()")
    }
}

fn journals() -> Journals {
    let mut g = JOURNALS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    g.get_or_insert_with(HashMap::new);
    Journals(g)
}

/// Write `file` as `project`'s journal on a background thread: encoding
/// and the durable flush took ~150 ms on a 113-track session, a stall of
/// the window (and of MIDI control) every journal interval when done on
/// it. False when this project's last write is still in flight (try again
/// later). A save, clear or synchronous write after this call wins over it.
pub fn write_in_background(project: PathBuf, file: Session) -> bool {
    let Some(generation) = begin(&project) else {
        return false;
    };
    let key = project.clone();
    if std::thread::Builder::new()
        .name("bitdepth-journal".into())
        .spawn(move || finish(&project, &file, generation))
        .is_err()
    {
        if let Some(s) = journals().get_mut(&key) {
            s.writing = false;
        }
        return false;
    }
    true
}

/// Mark a background write of `project`'s journal in flight; its
/// generation, or None if one already is.
fn begin(project: &Path) -> Option<u64> {
    let mut journals = journals();
    let state = journals.entry(project.to_path_buf()).or_default();
    if state.writing {
        return None;
    }
    state.writing = true;
    Some(state.generation)
}

/// Write the journal begun at `generation` unless a write or clear came
/// after it, and mark the project's background write done.
fn finish(project: &Path, file: &Session, generation: u64) {
    let mut journals = journals();
    if journals
        .get(project)
        .is_some_and(|s| s.generation == generation)
    {
        if let Err(e) = store(project, file) {
            *FAILED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
        }
    }
    if let Some(s) = journals.get_mut(project) {
        s.writing = false;
    }
}

/// The last background write's failure, once.
pub fn take_failure() -> Option<String> {
    FAILED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

/// Wait for `project`'s background write in flight to finish.
#[cfg(test)]
pub fn settle(project: &Path) {
    while journals().get(project).is_some_and(|s| s.writing) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// The project's journal, if it holds work newer than the saved file.
pub fn pending(project: &Path) -> Option<Session> {
    let journal = project.join(FILE);
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(j), Some(saved)) = (modified(&journal), modified(&project.join(SESSION))) {
        if j < saved {
            return None;
        }
    }
    Session::parse(&std::fs::read(journal).ok()?).ok()
}

pub fn clear(project: &Path) {
    let mut journals = journals();
    journals
        .entry(project.to_path_buf())
        .or_default()
        .generation += 1;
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

    fn file() -> Session {
        let mut f = Session::default();
        f.transport.tempo = 131.0;
        f
    }

    #[test]
    fn background_journal_writes_land_unless_a_later_clear_or_write_won() {
        let dir = crate::projects::scratch("journal-bg");
        assert!(super::write_in_background(dir.clone(), file()));
        super::settle(&dir);
        assert!(dir.join(super::FILE).exists(), "the background write lands");

        // A clear between the snapshot and the write: the write is dropped.
        super::clear(&dir);
        let generation = super::begin(&dir).expect("none in flight");
        assert!(
            super::begin(&dir).is_none(),
            "one background write at a time"
        );
        super::clear(&dir);
        super::finish(&dir, &file(), generation);
        assert!(
            !dir.join(super::FILE).exists(),
            "an older snapshot never lands after a clear"
        );
        assert!(super::begin(&dir).is_some(), "finish marks the write done");
    }

    use super::*;

    #[test]
    fn a_leftover_marker_means_the_last_run_crashed() {
        let m = crate::projects::scratch("marker").join("running");
        assert!(!crashed_then_mark(&m), "first launch");
        unmark(&m);
        assert!(!crashed_then_mark(&m), "after a clean quit");
        assert!(
            crashed_then_mark(&m),
            "the marker was never removed: a crash"
        );
    }

    #[test]
    fn only_a_journal_newer_than_the_saved_file_is_offered() {
        let dir = crate::projects::scratch("recovery");
        assert!(pending(&dir).is_none());
        let file = Session {
            next: 7,
            ..Default::default()
        };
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

#[cfg(test)]
mod fallback_tests {
    use super::*;

    /// A journal the project folder will not take (here: the "folder" is
    /// a file) is kept in the support folder instead, and the error says
    /// where.
    #[test]
    fn a_journal_the_project_will_not_take_goes_to_the_support_folder() {
        let root = std::env::temp_dir().join(format!("bloom-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let project = root.join("Song");
        std::fs::write(&project, b"not a folder").unwrap();
        let support = root.join("support");
        let e = write_or_fallback(&project, &support, &Session::default()).unwrap_err();
        let kept = fallback(&support, &project);
        assert!(kept.is_file(), "{e}");
        assert!(e.contains("kept in"), "{e}");
        let back: Session = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
        assert_eq!(back.tracks.len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
