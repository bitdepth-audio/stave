//! The open project, from the studio's side: New (from a template), Open,
//! Save, Save As, Save as Template, recovering a crashed run's unsaved
//! work, and importing audio files.
//!
//! Edits change the session in memory and mark it unsaved (`save()` in
//! `mod.rs`); the recovery journal follows them (see
//! `projects/recovery.rs`). Saving writes the project file atomically
//! with a rolling backup. Plugin states can only be read on the main
//! thread, so project work asked for elsewhere (the API) waits for the
//! window's next `poll` to run it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use super::{history, Shared, Studio};
use crate::media::Library;
use crate::projects::{self, recovery, template};
use crate::session::{Clip, Kind, SessionFile, SESSION};

/// Projects remembered for Open Recent.
pub const RECENT: usize = 10;
/// The rate imports convert to when no device is running.
const DEFAULT_RATE: u32 = 48_000;
/// How long a request from off the main thread waits for it (Save As
/// copies the project's audio, which can take a while).
const WAIT: Duration = Duration::from_secs(120);

/// Project work that needs the main thread.
pub enum Op {
    /// A new project from the named template, in the given folder (it
    /// must be new or empty) or the next `Untitled` in `~/Music/Bitdepth`.
    New(String, Option<PathBuf>),
    Open(PathBuf),
    Save,
    SaveAs(PathBuf),
    SaveTemplate(String),
    /// Take (true) or throw away (false) a crashed run's unsaved work.
    Recover(bool),
}

/// The studio's project bookkeeping.
#[derive(Default)]
pub struct Project {
    /// Changed since the last save.
    pub dirty: bool,
    journal: recovery::Journal,
    /// Each plugin's state as last read, by insert uid (a change is unsaved work).
    seen: HashMap<u32, Vec<u8>>,
    /// A crashed run's unsaved work, waiting for an answer.
    offer: Option<SessionFile>,
    queue: Vec<(Op, mpsc::Sender<Result<(), String>>)>,
}

impl Project {
    pub fn changed(&mut self) {
        self.dirty = true;
        self.journal.changed();
    }

    pub fn recovery_offered(&self) -> bool {
        self.offer.is_some()
    }
}

impl Studio {
    /// The session as a project file, with each plugin's current state.
    fn file(&mut self) -> SessionFile {
        self.capture_plugins();
        SessionFile { format: crate::session::FORMAT, next: self.next, next_clip: self.next_clip, transport: self.transport.clone(), main_db: self.main_db, tracks: self.tracks.clone() }
    }

    /// Read each plugin's state into its insert (main thread only);
    /// true when one changed since it was last read.
    fn capture_plugins(&mut self) -> bool {
        let Some(host) = self.plugins.get() else { return false };
        let states = host.states();
        let mut changed = false;
        for ins in self.tracks.iter_mut().flat_map(|t| t.inserts.iter_mut()) {
            if let Some(s) = states.get(&ins.uid) {
                changed |= self.project.seen.insert(ins.uid, s.clone()).is_some_and(|prev| prev != *s);
                ins.state.clone_from(s);
            }
        }
        changed
    }

    /// Take `file`'s session as the studio's.
    pub(super) fn adopt(&mut self, file: SessionFile) {
        self.next = file.next.max(1);
        self.next_clip = file.next_clip;
        self.selected = file.tracks.first().map(|t| t.id);
        self.tracks = file.tracks;
        self.transport = file.transport;
        self.main_db = file.main_db;
    }

    /// Replace the open project with `file` in `dir`. The old session
    /// leaves the engine first — its plugins close and its nodes go — so
    /// the new one's ids (which may repeat the old ones) start fresh.
    fn swap(&mut self, dir: PathBuf, file: SessionFile) {
        if !self.busy.is_empty() {
            self.halt();
        }
        self.tracks.clear();
        self.rebuild();
        // Leaving a project throws its unsaved work away (the window asked first).
        recovery::clear(&self.dir);
        self.dir = dir;
        self.media = Arc::new(Library::new());
        self.adopt(file);
        self.history = history::History::default();
        self.rec_tracks.clear();
        self.touches.clear();
        self.presets.clear();
        self.error = None;
        self.project = Project::default();
        self.load_media();
        self.sync_transport();
        self.rebuild();
        self.push_faders();
        self.remember();
    }

    /// Put the open project first in Open Recent (and so reopen it next launch).
    fn remember(&mut self) {
        let dir = self.dir.clone();
        self.prefs.recent.retain(|d| *d != dir);
        self.prefs.recent.insert(0, dir);
        self.prefs.recent.truncate(RECENT);
        if let Err(e) = self.prefs.save() {
            self.error = Some(e);
        }
    }

    pub(super) fn save_project(&mut self) -> Result<(), String> {
        let f = self.file();
        projects::write(&self.dir, &f)?;
        self.project.dirty = false;
        self.project.journal.written();
        Ok(())
    }

    /// Save into `dest` (a new folder, with copies of the audio) and keep
    /// working there.
    fn save_as(&mut self, dest: PathBuf) -> Result<(), String> {
        if dest == self.dir {
            return self.save_project();
        }
        if std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!("{} is not empty: pick a new folder", dest.display()));
        }
        let f = self.file();
        projects::copy_media(&f, &self.dir, &dest)?;
        projects::write(&dest, &f)?;
        recovery::clear(&self.dir);
        self.dir = dest;
        self.project.dirty = false;
        self.project.journal.written();
        self.remember();
        Ok(())
    }

    /// Save the session (with its audio) as template `name` in `templates`.
    fn save_template(&mut self, templates: &Path, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', ':']) || name.starts_with('.') {
            return Err(format!("“{name}” cannot be a template name"));
        }
        let dest = templates.join(name);
        let f = self.file();
        projects::copy_media(&f, &self.dir, &dest)?;
        projects::write(&dest, &f)
    }

    /// Start a new project from `template` in `dir`, or else in `root`
    /// (`Untitled`, `Untitled 2` …).
    fn new_project(&mut self, root: &Path, dir: Option<PathBuf>, templates: &Path, name: &str) -> Result<(), String> {
        let dir = match dir {
            Some(d) if std::fs::read_dir(&d).is_ok_and(|mut e| e.next().is_some()) => return Err(format!("{} is not empty: pick a new folder", d.display())),
            Some(d) => d,
            None => projects::untitled(root),
        };
        let saved = templates.join(name);
        let file = if saved.join(SESSION).is_file() {
            let f = projects::read(&saved)?;
            projects::copy_media(&f, &saved, &dir)?;
            f
        } else if name == template::DEFAULT {
            template::default(&self.io())
        } else {
            return Err(format!("there is no template “{name}”"));
        };
        projects::write(&dir, &file)?;
        self.swap(dir, file);
        Ok(())
    }

    fn open_project(&mut self, dir: PathBuf) -> Result<(), String> {
        if !dir.join(SESSION).is_file() {
            return Err(format!("{} is not a Bitdepth project (it has no {SESSION})", dir.display()));
        }
        let file = projects::read(&dir)?;
        self.swap(dir, file);
        Ok(())
    }

    fn recover(&mut self, take: bool) {
        match self.project.offer.take() {
            Some(file) if take => {
                self.swap(self.dir.clone(), file);
                self.project.changed();
            }
            _ => recovery::clear(&self.dir),
        }
    }

    fn run(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::New(t, dir) => self.new_project(&projects::root(), dir, &projects::templates(), &t),
            Op::Open(dir) => self.open_project(dir),
            Op::Save => self.save_project(),
            Op::SaveAs(dir) => self.save_as(dir),
            Op::SaveTemplate(name) => self.save_template(&projects::templates(), &name),
            Op::Recover(take) => {
                self.recover(take);
                Ok(())
            }
        }
    }

    /// The main thread's turn (from `poll`): run the queued project work,
    /// then journal unsaved work when it is due.
    pub(super) fn tick_project(&mut self) {
        for (op, done) in std::mem::take(&mut self.project.queue) {
            let r = self.run(op);
            let _ = done.send(r);
        }
        if !self.project.journal.ready() {
            return;
        }
        if self.capture_plugins() {
            self.project.dirty = true;
        }
        if self.project.dirty {
            let f = self.file();
            if let Err(e) = recovery::write(&self.dir, &f) {
                self.error = Some(format!("could not write the recovery journal: {e}"));
            }
        }
        self.project.journal.written();
    }

    /// This launch: if the last run crashed, offer its unsaved work back.
    pub(super) fn launch(&mut self) {
        if recovery::crashed_then_mark(&recovery::marker()) {
            self.project.offer = recovery::pending(&self.dir);
        } else {
            recovery::clear(&self.dir);
        }
        self.remember();
    }
}

/// The project to open at launch: the last one opened that is still
/// there and readable, else `Untitled` in `root` (or a new `Untitled N`
/// if that one cannot be read). A project that cannot be read is left
/// as it is on disk (so it can be repaired or restored from `Backup/`)
/// and why is returned with the one opened.
pub fn launch_project(recent: &[PathBuf], root: &Path) -> Result<(PathBuf, SessionFile, Option<String>), String> {
    let mut problem = None;
    let readable = |dir: &Path, problem: &mut Option<String>| match projects::read(dir) {
        Ok(f) => Some(f),
        Err(e) => {
            *problem = Some(format!("could not open {} ({e}); it is untouched, and its backups are in its {} folder", dir.display(), projects::backup::FOLDER));
            None
        }
    };
    for dir in recent.iter().filter(|d| d.join(SESSION).is_file()) {
        if let Some(f) = readable(dir, &mut problem) {
            return Ok((dir.clone(), f, problem));
        }
    }
    let untitled = root.join("Untitled");
    std::fs::create_dir_all(&untitled).map_err(|e| format!("could not make {}: {e}", untitled.display()))?;
    if let Some(f) = readable(&untitled, &mut problem) {
        return Ok((untitled, f, problem));
    }
    let fresh = projects::untitled(root);
    std::fs::create_dir_all(&fresh).map_err(|e| format!("could not make {}: {e}", fresh.display()))?;
    Ok((fresh, SessionFile { next: 1, ..Default::default() }, problem))
}

/// The project `--project` names: the one in `dir`, or a new empty one
/// when `dir` is missing or empty (anything else is refused, so a
/// folder that is not a project is never written into).
pub fn given_project(dir: &Path) -> Result<SessionFile, String> {
    if dir.join(SESSION).is_file() {
        return projects::read(dir).map_err(|e| format!("could not open {}: {e}", dir.display()));
    }
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{} is not a Bitdepth project (it has no {SESSION}) and is not empty", dir.display()));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    Ok(SessionFile { next: 1, ..Default::default() })
}

/// Run project work: at once on the main thread, else on its next poll.
pub fn request(st: &Shared, op: Op) -> Result<(), String> {
    let rx = {
        let mut s = crate::studio::lock(st);
        if s.plugins.get().is_some() {
            return s.run(op);
        }
        let (tx, rx) = mpsc::channel();
        s.project.queue.push((op, tx));
        rx
    };
    rx.recv_timeout(WAIT).map_err(|_| "the window did not get to the request".to_string())?
}

/// The browser's settings, kept in prefs beside Open Recent: its library
/// folders (until some are chosen, the usual ones found on this Mac) and
/// the preview level, dB.
pub fn library(st: &Shared) -> (Vec<PathBuf>, f32) {
    let s = crate::studio::lock(st);
    let roots = if s.prefs.library_roots.is_empty() { crate::browser::places::default_roots(&projects::home(), Path::new("/Volumes")) } else { s.prefs.library_roots.clone() };
    (roots, s.prefs.preview_db)
}

pub fn set_library(st: &Shared, roots: Vec<PathBuf>) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    s.prefs.library_roots = roots;
    s.prefs.save()
}

pub fn set_preview_level(st: &Shared, db: f32) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    s.prefs.preview_db = db;
    s.prefs.save()
}

/// A clean quit: no recovery offered next launch.
pub fn shutdown(st: &Shared) {
    let s = crate::studio::lock(st);
    recovery::clear(&s.dir);
    recovery::unmark(&recovery::marker());
}

/// Import `source` as a clip at `beat` on audio track `track`, or on a
/// new audio track named after the file; returns the clip's id. The
/// decoding, rate conversion and peaks run on the calling thread with the
/// studio unlocked.
pub fn import(st: &Shared, source: &Path, track: Option<u32>, beat: f64) -> Result<u32, String> {
    let (dir, rate) = {
        let s = crate::studio::lock(st);
        if let Some(id) = track {
            if !s.tracks.iter().any(|t| t.id == id && t.kind == Kind::Audio) {
                return Err(format!("track {id} is not an audio track"));
            }
        }
        (s.dir.clone(), s.rig.as_ref().map_or(DEFAULT_RATE, |r| r.status().sample_rate.round() as u32))
    };
    let a = projects::import::import(&dir, source, rate)?;
    let mut s = crate::studio::lock(st);
    if s.dir != dir {
        return Err("another project was opened during the import".into());
    }
    let ti = match track.and_then(|id| s.tracks.iter().position(|t| t.id == id && t.kind == Kind::Audio)) {
        Some(ti) => ti,
        None if track.is_some() => return Err("the track was deleted during the import".into()),
        None => {
            let id = s.add(Kind::Audio);
            let ti = s.tracks.iter().position(|t| t.id == id).expect("just added");
            s.tracks[ti].name.clone_from(&a.name);
            ti
        }
    };
    s.checkpoint("Import audio", None);
    s.next_clip += 1;
    let clip = Clip { id: s.next_clip, name: a.name, file: a.file.clone(), start: beat.max(0.0), offset: 0.0, length: a.media.seconds, fade_in: 0.0, fade_out: 0.0, notes: Vec::new(), expression: Vec::new() };
    let id = clip.id;
    Arc::make_mut(&mut s.media).insert(a.file, a.media);
    s.place(ti, clip);
    s.save();
    s.rebuild();
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Track, Transport};
    use std::sync::Mutex;
    use stave_host::wav;

    fn studio(dir: PathBuf) -> Studio {
        let mut s = Studio::empty(dir);
        s.tracks = vec![Track::new(1, Kind::Audio, "Gtr".into()), Track::new(2, Kind::Return, "Return".into())];
        s.next = 3;
        s
    }

    #[test]
    fn a_project_saves_reopens_and_saves_as_with_its_audio() {
        let root = projects::scratch("studio-roundtrip");
        let a = root.join("Song");
        std::fs::create_dir_all(&a).unwrap();
        wav::write(&a.join("Take 1.wav"), &wav::Audio { sample_rate: 48_000, channels: vec![vec![0.1; 4800]] }).unwrap();
        let mut s = studio(a.clone());
        s.tracks[0].clips.push(Clip { id: 1, name: "Take 1".into(), file: "Take 1.wav".into(), start: 2.0, offset: 0.0, length: 0.1, fade_in: 0.0, fade_out: 0.0, notes: Vec::new(), expression: Vec::new() });
        s.next_clip = 1;
        s.transport.tempo = 97.0;
        s.save();
        assert!(s.project.dirty);
        s.save_project().unwrap();
        assert!(!s.project.dirty);

        let mut t = studio(root.join("Other"));
        t.open_project(a.clone()).unwrap();
        assert_eq!(t.transport.tempo, 97.0);
        assert_eq!(t.tracks[0].clips[0].start, 2.0);
        assert!(t.media.contains_key("Take 1.wav"), "the clips' audio loads");
        assert!(t.history.can_undo().is_none(), "opening is not an undo step");
        assert!(t.open_project(root.join("nothing")).is_err());

        let b = root.join("Song v2");
        t.save_as(b.clone()).unwrap();
        assert_eq!(t.dir, b);
        assert!(b.join("Take 1.wav").is_file(), "the audio is copied");
        assert_eq!(projects::read(&b).unwrap().transport.tempo, 97.0);
        assert!(t.save_as(a).is_err(), "a folder with a project in it is refused");
    }

    #[test]
    fn new_projects_come_from_templates() {
        let root = projects::scratch("studio-new");
        let templates = root.join("Templates");
        let mut s = studio(root.join("Song"));
        s.transport = Transport { tempo: 140.0, ..Transport::default() };
        s.save_template(&templates, "Fast").unwrap();
        assert!(s.save_template(&templates, "a/b").is_err());
        s.new_project(&root, None, &templates, template::DEFAULT).unwrap();
        assert_eq!(s.dir, root.join("Untitled"));
        assert_eq!(s.tracks.iter().filter(|t| t.kind == Kind::Audio).count(), 4);
        assert_eq!(s.tracks.iter().filter(|t| t.kind == Kind::Return).count(), 2);
        assert!(root.join("Untitled").join(SESSION).is_file(), "a new project is saved at once");
        s.new_project(&root, None, &templates, "Fast").unwrap();
        assert_eq!(s.dir, root.join("Untitled 2"));
        assert_eq!(s.transport.tempo, 140.0);
        assert!(s.new_project(&root, None, &templates, "Missing").is_err());
    }

    #[test]
    fn unsaved_work_is_journalled_and_recovered() {
        let dir = projects::scratch("studio-recover");
        let mut s = studio(dir.clone());
        s.save_project().unwrap();
        s.transport.tempo = 133.0;
        s.save();
        s.project.journal = recovery::Journal::default();
        s.tick_project();
        let journal = recovery::pending(&dir).expect("the change is journalled");
        assert_eq!(journal.transport.tempo, 133.0);

        // A crashed run's journal, offered at the next launch and taken.
        let mut t = studio(dir.clone());
        t.adopt(projects::read(&dir).unwrap());
        assert_eq!(t.transport.tempo, 120.0);
        t.project.offer = recovery::pending(&dir);
        t.recover(true);
        assert_eq!(t.transport.tempo, 133.0);
        assert!(t.project.dirty, "recovered work is unsaved until saved");
        t.save_project().unwrap();
        assert!(recovery::pending(&dir).is_none(), "saving retires the journal");
    }

    #[test]
    fn an_import_lands_at_its_beat_converted_to_the_session_rate() {
        let root = projects::scratch("studio-import");
        let project = root.join("Song");
        std::fs::create_dir_all(&project).unwrap();
        let src = root.join("loop.wav");
        wav::write(&src, &wav::Audio { sample_rate: 44_100, channels: vec![vec![0.2; 44_100], vec![0.1; 44_100]] }).unwrap();
        let st: Shared = Arc::new(Mutex::new(studio(project.clone())));
        let id = import(&st, &src, Some(1), 8.0).unwrap();
        let s = crate::studio::lock(&st);
        let c = &s.tracks[0].clips[0];
        assert_eq!((c.id, c.start, c.name.as_str()), (id, 8.0, "loop"));
        assert!((c.length - 1.0).abs() < 1e-9, "a second at 44.1 kHz is a second at 48 kHz");
        assert_eq!(s.media[&c.file].data[0].len(), 48_000);
        assert!(s.project.dirty);
        drop(s);
        // No track: a new audio track named after the file.
        import(&st, &src, None, 0.0).unwrap();
        let s = crate::studio::lock(&st);
        let t = s.tracks.iter().find(|t| t.name == "loop").expect("a new track");
        assert_eq!((t.kind, t.clips.len()), (Kind::Audio, 1));
        drop(s);
        assert!(import(&st, &src, Some(2), 0.0).is_err(), "a return takes no clips");
    }

    #[test]
    fn launch_skips_an_unreadable_project_and_leaves_it_alone() {
        let root = projects::scratch("studio-launch");
        let (bad, good) = (root.join("Bad"), root.join("Good"));
        projects::write(&good, &SessionFile { next: 5, ..Default::default() }).unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join(SESSION), b"garbage{").unwrap();
        let (dir, file, problem) = launch_project(&[bad.clone(), good.clone()], &root).unwrap();
        assert_eq!((dir, file.next), (good, 5), "the next recent project opens");
        assert!(problem.is_some_and(|p| p.contains("Bad")), "and why the first did not");
        assert_eq!(std::fs::read(bad.join(SESSION)).unwrap(), b"garbage{", "untouched");
        // Nothing readable at all: a new Untitled, never over the broken one.
        std::fs::create_dir_all(root.join("Untitled")).unwrap();
        std::fs::write(root.join("Untitled").join(SESSION), b"{").unwrap();
        let (dir, file, problem) = launch_project(&[bad], &root).unwrap();
        assert_eq!((dir, file.tracks.len()), (root.join("Untitled 2"), 0));
        assert!(problem.is_some());
    }

    #[test]
    fn a_new_project_goes_in_the_folder_asked_for_if_it_is_empty() {
        let root = projects::scratch("studio-new-dir");
        let mut s = studio(root.join("Song"));
        s.new_project(&root, Some(root.join("Here")), &root.join("Templates"), template::DEFAULT).unwrap();
        assert_eq!(s.dir, root.join("Here"));
        assert!(root.join("Here").join(SESSION).is_file());
        assert!(s.new_project(&root, Some(root.join("Here")), &root.join("Templates"), template::DEFAULT).is_err(), "not over a project");
    }
}
