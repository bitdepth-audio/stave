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
use crate::session::{Clip, Kind, Session, SESSION};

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
    CollectAs(PathBuf),
    SaveTemplate(String),
    /// Read every plugin's state into the session and keep a copy of it
    /// (with its folder) for work that runs off the main thread.
    Snapshot,
    /// Take (true) or throw away (false) a crashed run's unsaved work.
    Recover(bool),
    RoutingHistory {
        dir: PathBuf,
        back: bool,
        label: &'static str,
    },
    InstrumentOutputs {
        dir: PathBuf,
        track: u32,
        uid: u32,
        split: bool,
    },
}

/// The studio's project bookkeeping.
#[derive(Default)]
pub struct Project {
    /// Changed since the last save.
    pub dirty: bool,
    journal: recovery::Journal,
    /// Each plugin's state as last read, by insert uid (a change is unsaved work).
    seen: HashMap<u32, crate::session::SharedVec<u8>>,
    /// Inserts read at least once since the project opened. The first
    /// read is a baseline, not an edit: a plugin hands back what it was
    /// given rounded or quantized, which made an untouched project dirty.
    read: std::collections::HashSet<u32>,
    /// A crashed run's unsaved work, waiting for an answer.
    offer: Option<Session>,
    queue: Vec<(Op, mpsc::Sender<Result<(), String>>)>,
    last_collect: Option<CollectReport>,
    last_snapshot: Option<(Session, PathBuf, Arc<crate::plugins::AllLabels>)>,
}

#[derive(Clone, Debug, Default)]
pub struct CollectReport {
    pub folder: PathBuf,
    pub copied: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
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
    fn file(&mut self) -> Session {
        self.capture_plugins();
        self.capture_ara(true);
        self.session.clone()
    }

    /// Read ARA plug-ins' archives (their edits) into the session: every
    /// document's with `all`, else those whose plug-in reported a change.
    /// True when an archive changed.
    pub(super) fn capture_ara(&mut self, all: bool) -> bool {
        let Some(host) = self.plugins.get() else {
            return false;
        };
        let mut changed = false;
        for (id, bytes) in host.ara.capture(all) {
            let same = self
                .session
                .ara
                .get(&id)
                .is_some_and(|b| b.as_slice() == bytes.as_slice());
            if !same {
                self.session.ara.insert(id, bytes.into());
                changed = true;
            }
        }
        changed
    }

    /// Read each plugin's state into its insert (main thread only);
    /// true when one changed since it was last read.
    pub(super) fn capture_plugins(&mut self) -> bool {
        let Some(host) = self.plugins.get() else {
            return false;
        };
        let mut changed = false;
        for ti in 0..self.session.tracks.len() {
            for ii in 0..self.session.tracks[ti].inserts.len() {
                let current = &self.session.tracks[ti].inserts[ii];
                let Some(plugin) = host.plugin_mut(current.uid) else {
                    continue;
                };
                let mut captured = current.clone();
                let baseline = self.project.read.insert(current.uid);
                if plugin.capture(&mut captured) {
                    let previous = self
                        .project
                        .seen
                        .insert(current.uid, captured.state.clone());
                    changed |= previous.is_some_and(|state| {
                        !state.same_version(&captured.state) && state != captured.state
                    });
                }
                let values_changed = current.values != captured.values;
                changed |= values_changed && !baseline;
                if !current.state.same_version(&captured.state) || values_changed {
                    self.session.tracks[ti].inserts[ii] = captured;
                }
            }
        }
        changed
    }

    /// Take `file`'s session as the studio's.
    pub(super) fn adopt(&mut self, file: Session) {
        self.selected = file.tracks.first().map(|t| t.id);
        self.session = Session {
            next: file.next.max(1),
            ..file
        };
        self.notify();
        self.strip_view = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replace the open project with `file` in `dir`. The old session
    /// leaves the engine first — its plugins close and its nodes go — so
    /// the new one's ids (which may repeat the old ones) start fresh.
    fn swap(&mut self, dir: PathBuf, file: Session) {
        if !self.activity.is_idle() {
            self.halt();
        }
        self.session.tracks.clear();
        self.rebuild();
        if let Some(host) = self.plugins.get() {
            host.ara.close();
        }
        // Leaving a project throws its unsaved work away (the window asked first).
        recovery::clear(&self.dir);
        self.dir = dir;
        let file = resolve_replica_paths(file, &self.dir, &self.catalog);
        self.media = Arc::new(Library::new());
        self.adopt(file);
        self.history = history::History::default();
        self.rec_tracks.clear();
        self.touches.clear();
        self.presets.clear();
        self.notices.new_project();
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
            self.notices.fail(super::notice::Domain::Project, e);
        }
    }

    pub(super) fn save_project(&mut self) -> Result<(), String> {
        let f = self.file();
        projects::write(&self.dir, &f)?;
        if self.project.dirty {
            self.notify();
        }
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
            return Err(format!(
                "{} is not empty: pick a new folder",
                dest.display()
            ));
        }
        let f = self.file();
        projects::copy_media(&f, &self.dir, &dest)?;
        projects::write(&dest, &f)?;
        recovery::clear(&self.dir);
        self.dir = dest;
        self.notify();
        self.project.dirty = false;
        self.project.journal.written();
        self.remember();
        Ok(())
    }

    fn collect_as(&mut self, dest: PathBuf) -> Result<CollectReport, String> {
        if dest == self.dir {
            return Err("Collect and Save As needs a new project folder".into());
        }
        if std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!(
                "{} is not empty: pick a new folder",
                dest.display()
            ));
        }
        let mut file = self.file();
        let mut report = CollectReport {
            folder: dest.clone(),
            ..Default::default()
        };
        let mut copied = HashMap::<PathBuf, PathBuf>::new();
        let models = dest.join("Models");
        for track in &mut file.tracks {
            for insert in &mut track.inserts {
                if !crate::models::replica::is_replica(insert, &self.catalog) {
                    continue;
                }
                let Some(paths) = crate::models::replica::paths(&insert.state) else {
                    continue;
                };
                let model =
                    collect_external(paths.model.as_deref(), &models, &mut copied, &mut report);
                let ir = collect_external(paths.ir.as_deref(), &models, &mut copied, &mut report);
                insert.state = crate::models::replica::rewrite_paths(
                    &insert.state,
                    model.as_deref().or(paths.model.as_deref()),
                    ir.as_deref().or(paths.ir.as_deref()),
                )
                .into();
            }
        }
        projects::copy_media(&file, &self.dir, &dest)?;
        projects::write(&dest, &file)?;
        recovery::clear(&self.dir);
        self.dir = dest;
        self.adopt(file);
        self.rebuild();
        self.project.dirty = false;
        self.project.journal.written();
        self.remember();
        Ok(report)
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
    fn new_project(
        &mut self,
        root: &Path,
        dir: Option<PathBuf>,
        templates: &Path,
        name: &str,
    ) -> Result<(), String> {
        let dir = match dir {
            Some(d) if std::fs::read_dir(&d).is_ok_and(|mut e| e.next().is_some()) => {
                return Err(format!("{} is not empty: pick a new folder", d.display()));
            }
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
            return Err(format!(
                "{} is not a Bitdepth project (it has no {SESSION})",
                dir.display()
            ));
        }
        let file = projects::read(&dir)?;
        self.swap(dir, file);
        self.adopt_interrupted_take();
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
        // Whichever session was chosen, a take the crash interrupted joins it.
        self.adopt_interrupted_take();
    }

    fn run(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::RoutingHistory { dir, back, label } => {
                if dir != self.dir || self.next_step(back).map(|(l, _)| l) != Some(label) {
                    return Err("The project or its edit history changed before undo".into());
                }
                self.step(back).map(|_| ()).ok_or_else(|| {
                    self.notices
                        .error_in(super::notice::Domain::Edit)
                        .map_or_else(|| "Could not restore output layout".into(), str::to_string)
                })
            }
            Op::InstrumentOutputs {
                dir,
                track,
                uid,
                split,
            } => {
                if dir != self.dir {
                    return Err("The project changed before output setup".into());
                }
                self.configure_instrument(track, uid, split)
            }
            Op::New(t, dir) => self.new_project(&projects::root(), dir, &projects::templates(), &t),
            Op::Open(dir) => self.open_project(dir),
            Op::Save => self.save_project(),
            Op::SaveAs(dir) => self.save_as(dir),
            Op::CollectAs(dir) => {
                let report = self.collect_as(dir)?;
                self.project.last_collect = Some(report);
                Ok(())
            }
            Op::SaveTemplate(name) => self.save_template(&projects::templates(), &name),
            Op::Snapshot => {
                let labels = self.plugins.get().map(|h| h.labels()).unwrap_or_default();
                self.project.last_snapshot = Some((self.file(), self.dir.clone(), labels));
                Ok(())
            }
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
        let ara = self.capture_ara(false);
        if self.capture_plugins() || ara {
            self.project.dirty = true;
            self.notify();
        }
        if let Some(e) = recovery::take_failure() {
            self.notices.fail(
                super::notice::Domain::Project,
                format!("could not write the recovery journal: {e}"),
            );
        }
        if self.project.dirty
            && !recovery::write_in_background(self.dir.clone(), self.session.clone())
        {
            return; // the last one is still writing: next frame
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
        // A take the last run was writing when it died goes on the timeline
        // (once the offer above is answered, onto the session chosen).
        if self.project.offer.is_none() {
            self.adopt_interrupted_take();
        }
        self.remember();
    }
}

/// The project to open at launch: the last one opened that is still
/// there and readable, else `Untitled` in `root` (or a new `Untitled N`
/// if that one cannot be read). A project that cannot be read is left
/// as it is on disk (so it can be repaired or restored from `Backup/`)
/// and why is returned with the one opened.
pub fn launch_project(
    recent: &[PathBuf],
    root: &Path,
) -> Result<(PathBuf, Session, Option<String>), String> {
    let mut problem = None;
    let readable = |dir: &Path, problem: &mut Option<String>| match projects::read(dir) {
        Ok(f) => Some(f),
        Err(e) => {
            *problem = Some(format!(
                "could not open {} ({e}); it is untouched, and its backups are in its {} folder",
                dir.display(),
                projects::backup::FOLDER
            ));
            None
        }
    };
    for dir in recent.iter().filter(|d| d.join(SESSION).is_file()) {
        if let Some(f) = readable(dir, &mut problem) {
            return Ok((dir.clone(), f, problem));
        }
    }
    let untitled = root.join("Untitled");
    std::fs::create_dir_all(&untitled)
        .map_err(|e| format!("could not make {}: {e}", untitled.display()))?;
    if let Some(f) = readable(&untitled, &mut problem) {
        return Ok((untitled, f, problem));
    }
    let fresh = projects::untitled(root);
    std::fs::create_dir_all(&fresh)
        .map_err(|e| format!("could not make {}: {e}", fresh.display()))?;
    Ok((
        fresh,
        Session {
            next: 1,
            ..Default::default()
        },
        problem,
    ))
}

/// The project `--project` names: the one in `dir`, or a new empty one
/// when `dir` is missing or empty (anything else is refused, so a
/// folder that is not a project is never written into).
pub fn given_project(dir: &Path) -> Result<Session, String> {
    if dir.join(SESSION).is_file() {
        return projects::read(dir).map_err(|e| format!("could not open {}: {e}", dir.display()));
    }
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} is not a Bitdepth project (it has no {SESSION}) and is not empty",
            dir.display()
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    Ok(Session {
        next: 1,
        ..Default::default()
    })
}

/// Run project work: at once on the main thread, else on its next poll.
fn collect_external(
    source: Option<&Path>,
    models: &Path,
    copied: &mut HashMap<PathBuf, PathBuf>,
    report: &mut CollectReport,
) -> Option<PathBuf> {
    let source = source?;
    if let Some(dest) = copied.get(source) {
        return Some(dest.clone());
    }
    if !source.is_file() {
        report.missing.push(source.to_path_buf());
        return None;
    }
    let name = source.file_name()?;
    let base = models.join(name);
    let dest = (1..)
        .map(|n| {
            if n == 1 {
                base.clone()
            } else {
                let stem = base.file_stem().unwrap_or_default().to_string_lossy();
                let ext = base.extension().map(|e| e.to_string_lossy());
                models.join(match ext {
                    Some(ext) => format!("{stem} {n}.{ext}"),
                    None => format!("{stem} {n}"),
                })
            }
        })
        .find(|p| !p.exists())?;
    if let Err(e) =
        std::fs::create_dir_all(models).and_then(|_| std::fs::copy(source, &dest).map(|_| ()))
    {
        report.missing.push(source.to_path_buf());
        let _ = e;
        return None;
    }
    copied.insert(source.to_path_buf(), dest.clone());
    report.copied.push(dest.clone());
    Some(dest)
}

fn resolve_replica_paths(
    mut file: Session,
    dir: &Path,
    catalog: &[bitdepth_plugins::PluginInfo],
) -> Session {
    let models = dir.join("Models");
    for track in &mut file.tracks {
        for insert in &mut track.inserts {
            if !crate::models::replica::is_replica(insert, catalog) {
                continue;
            }
            let Some(paths) = crate::models::replica::paths(&insert.state) else {
                continue;
            };
            let local = |path: Option<&Path>| {
                path.map(|p| {
                    if p.exists() {
                        return p.to_path_buf();
                    }
                    p.file_name()
                        .map_or_else(|| p.to_path_buf(), |n| models.join(n))
                })
            };
            let model = local(paths.model.as_deref());
            let ir = local(paths.ir.as_deref());
            let model = model.filter(|p| p.is_file()).or(paths.model);
            let ir = ir.filter(|p| p.is_file()).or(paths.ir);
            insert.state = crate::models::replica::rewrite_paths(
                &insert.state,
                model.as_deref(),
                ir.as_deref(),
            )
            .into();
        }
    }
    file
}

pub fn collect_as(st: &Shared, dir: PathBuf) -> Result<CollectReport, String> {
    request(st, Op::CollectAs(dir))?;
    crate::studio::lock(st)
        .project
        .last_collect
        .take()
        .ok_or_else(|| "collect report was not returned".into())
}

/// The session with each plugin's current state, its project folder, and
/// the loaded plugins' labels.
fn session_file(st: &Shared) -> Result<(Session, PathBuf, Arc<crate::plugins::AllLabels>), String> {
    request(st, Op::Snapshot)?;
    crate::studio::lock(st)
        .project
        .last_snapshot
        .take()
        .ok_or_else(|| "the session snapshot was not returned".into())
}

/// Export the open project as a `.dawproject` at `file` (default
/// `Exports/<project>.dawproject` in it): the file and what did not map.
/// The audio is read and the archive written with the studio unlocked.
pub fn export_dawproject(
    st: &Shared,
    file: Option<PathBuf>,
) -> Result<(PathBuf, crate::projects::import_report::ImportReport), String> {
    let (session, dir, labels) = session_file(st)?;
    let catalog = crate::studio::catalog(st);
    let file = file.unwrap_or_else(|| {
        dir.join("Exports")
            .join(format!("{}.dawproject", projects::name(&dir)))
    });
    let report = crate::dawproject::export::write_file(&session, &dir, &file, &catalog, &labels)?;
    Ok((file, report))
}

/// File › Import DAWproject: `file` as a new project under the projects
/// folder, then opened; what the window says about it. Runs on the
/// calling thread (not the window's): the audio is decoded here.
pub fn import_dawproject(st: &Shared, file: &Path) -> Result<String, String> {
    let (project, mapped) = crate::dawproject::import::write_project(
        file,
        &projects::root(),
        &crate::studio::catalog(st),
        import_rate(st),
    )?;
    request(st, Op::Open(project.clone()))?;
    Ok(crate::dawproject::summary(
        &format!("Imported ‘{}’", projects::name(&project)),
        &mapped.report,
        "Import report.txt in the project",
    ))
}

/// File › Export DAWproject: the open project to `file`, with what did
/// not map beside it (`… report.txt`); what the window says about it.
pub fn export_dawproject_to(st: &Shared, file: PathBuf) -> Result<String, String> {
    let (file, report) = export_dawproject(st, Some(file))?;
    let name = file
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let beside = format!(
        "{} report.txt",
        file.file_stem()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    );
    if !report.items.is_empty() {
        std::fs::write(file.with_file_name(&beside), report.text())
            .map_err(|e| format!("could not write the export report: {e}"))?;
    }
    Ok(crate::dawproject::summary(
        &format!("Exported {name}"),
        &report,
        &format!("{beside} beside it"),
    ))
}

pub fn request(st: &Shared, op: Op) -> Result<(), String> {
    let rx = {
        let mut s = crate::studio::lock(st);
        if s.plugins.get().is_some() {
            return s.run(op);
        }
        let (tx, rx) = mpsc::channel();
        s.project.queue.push((op, tx));
        s.notify();
        rx
    };
    rx.recv_timeout(WAIT)
        .map_err(|_| "the window did not get to the request".to_string())?
}

/// The browser's settings, kept in prefs beside Open Recent: its library
/// folders (until some are chosen, the usual ones found on this Mac) and
/// the preview level, dB.
pub fn library(st: &Shared) -> (Vec<PathBuf>, f32) {
    let s = crate::studio::lock(st);
    let roots = if s.prefs.library_roots.is_empty() {
        crate::browser::places::default_roots(&projects::home(), Path::new("/Volumes"))
    } else {
        s.prefs.library_roots.clone()
    };
    (roots, s.prefs.preview_db)
}

pub fn set_library(st: &Shared, roots: Vec<PathBuf>) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    if s.prefs.library_roots == roots {
        return Ok(());
    }
    s.prefs.library_roots = roots;
    s.notify();
    s.prefs.save()
}

pub fn set_preview_level(st: &Shared, db: f32) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    if s.prefs.preview_db == db {
        return Ok(());
    }
    s.prefs.preview_db = db;
    s.notify();
    s.prefs.save()
}

/// A clean quit: no recovery offered next launch.
/// Get ready for the process to end (main thread). `asked`: the user
/// has answered the unsaved-work question (the window closed), so nothing
/// is offered back next launch; otherwise (macOS quit Bloom from outside:
/// Dock, logout, restart) unsaved work is journalled now and offered back.
///
/// Any take is finished, and the audio device closes (getting its rate
/// back), but the engine and every plugin are left alive: the process
/// then ends without running destructors (see `quit`), since plugin
/// libraries crash in theirs (UAD's SDK, on every quit) and nothing
/// Bloom keeps needs one.
pub fn close(st: &Shared, asked: bool) {
    let mut s = crate::studio::lock(st);
    s.halt();
    // ARA plug-ins' edits (Melodyne's) are part of the unsaved work.
    let ara = s.capture_ara(false);
    let dirty = s.capture_plugins() || ara || s.project.dirty;
    if asked || !dirty {
        recovery::clear(&s.dir);
        recovery::unmark(&recovery::marker());
    } else {
        let f = s.session.clone();
        // Nothing can be shown any more: the work goes to the support
        // folder if the project's disk will not take it.
        if let Err(e) = recovery::write_or_fallback(&s.dir, &crate::projects::support(), &f) {
            eprintln!("could not write the recovery journal: {e}");
        }
    }
    // A render has the engine on its own thread: the process just ends.
    if let Some(mut rig) = s.rig.take() {
        if let Ok(engine) = rig.lend() {
            std::mem::forget(engine);
        }
        drop(rig);
    }
}

/// The rate imported audio is converted to: the device's, else 48 kHz.
pub fn import_rate(st: &Shared) -> u32 {
    crate::studio::lock(st)
        .rig
        .as_ref()
        .map_or(DEFAULT_RATE, |r| r.status().sample_rate.round() as u32)
}

/// Import `source` as a clip at `beat` on audio track `track`, or on a
/// new audio track named after the file; returns the clip's id. The
/// decoding, rate conversion and peaks run on the calling thread with the
/// studio unlocked.
pub fn import(st: &Shared, source: &Path, track: Option<u32>, beat: f64) -> Result<u32, String> {
    let rate = import_rate(st);
    let dir = {
        let s = crate::studio::lock(st);
        if let Some(id) = track {
            if !s
                .session
                .tracks
                .iter()
                .any(|t| t.id == id && t.kind == Kind::Audio)
            {
                return Err(format!("track {id} is not an audio track"));
            }
        }
        s.dir.clone()
    };
    let a = projects::import::import(&dir, source, rate)?;
    let mut s = crate::studio::lock(st);
    if s.dir != dir {
        return Err("another project was opened during the import".into());
    }
    let ti = match track.and_then(|id| {
        s.session
            .tracks
            .iter()
            .position(|t| t.id == id && t.kind == Kind::Audio)
    }) {
        Some(ti) => ti,
        None if track.is_some() => return Err("the track was deleted during the import".into()),
        None => {
            let id = s.add(Kind::Audio);
            let ti = s
                .session
                .tracks
                .iter()
                .position(|t| t.id == id)
                .expect("just added");
            s.session.tracks[ti].name.clone_from(&a.name);
            ti
        }
    };
    s.checkpoint("Import audio", None);
    s.session.next_clip += 1;
    let clip = Clip {
        id: s.session.next_clip,
        name: a.name,
        file: a.file.clone(),
        start: beat.max(0.0),
        offset: 0.0,
        length: a.media.seconds,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        notes: Default::default(),
        expression: Vec::new(),
        transpose: 0,
        detune: 0,
    };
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

    #[test]
    fn collect_external_copies_once_and_reports_missing_sources() {
        let root = projects::scratch("collect-files");
        let source = root.join("outside.nam");
        let dest = root.join("New/Models");
        std::fs::write(&source, b"model").unwrap();
        let missing = root.join("missing.wav");
        let (mut copied, mut report) = (HashMap::new(), CollectReport::default());
        let first = collect_external(Some(&source), &dest, &mut copied, &mut report).unwrap();
        let second = collect_external(Some(&source), &dest, &mut copied, &mut report).unwrap();
        assert_eq!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"model");
        assert!(collect_external(Some(&missing), &dest, &mut copied, &mut report).is_none());
        assert_eq!(report.copied, [first]);
        assert_eq!(report.missing, [missing]);
    }
    use crate::session::{Track, Transport};
    use stave_host::wav;
    use std::sync::Mutex;

    fn studio(dir: PathBuf) -> Studio {
        let mut s = Studio::empty(dir);
        s.session.tracks = vec![
            Track::new(1, Kind::Audio, "Gtr".into()),
            Track::new(2, Kind::Return, "Return".into()),
        ]
        .into();
        s.session.next = 3;
        s
    }

    #[test]
    fn opening_what_was_saved_gives_the_same_session() {
        let mut s = studio(std::env::temp_dir().join("bitdepth-session-whole"));
        s.session.next_clip = 9;
        s.session.main_db = -3.0;
        s.session.main_strip.limiter = !s.session.main_strip.limiter;
        s.session.transport.tempo = 97.0;
        s.session.knobs.push(crate::session::Knob {
            cc: 20,
            uid: 1,
            index: 0,
            fader: true,
            lo: 100,
            hi: 900,
        });
        let saved = serde_json::to_string(&s.file()).unwrap();
        for field in [
            "next_clip",
            "main_db",
            "main_strip",
            "transport",
            "tracks",
            "knobs",
        ] {
            assert!(
                saved.contains(&format!("\"{field}\":")),
                "{field} in {saved}"
            );
        }
        let mut opened = Studio::empty(std::env::temp_dir().join("bitdepth-session-whole-2"));
        opened.adopt(Session::parse(saved.as_bytes()).unwrap());
        assert_eq!(serde_json::to_string(&opened.file()).unwrap(), saved);
    }

    #[test]
    fn snapshots_share_idle_tracks_and_isolate_edits_undo_and_same_folder_reopen() {
        use crate::automation::{Bp, Param};
        use crate::session::Note;
        use crate::studio::{
            add_midi_clip, edit_track, lock, poll, redo, select, set_envelope, set_notes,
            set_param, snapshot, undo,
        };

        let dir = projects::scratch("snapshot-versions");
        let mut s = studio(dir.clone());
        s.session.tracks[0].kind = Kind::Midi;
        let st = Arc::new(Mutex::new(s));
        let note = |key| Note {
            key,
            beat: 0.0,
            len: 0.5,
            velocity: 0.8,
            ..Default::default()
        };
        let first = add_midi_clip(&st, 1, 0.0, 4.0, vec![note(60)]).unwrap();
        add_midi_clip(&st, 1, 4.0, 4.0, vec![note(65)]).unwrap();
        let initial = snapshot(&st);
        poll(&st);
        select(&st, 2);
        let idle = snapshot(&st);
        assert!(initial.tracks.same_version(&idle.tracks));
        assert!(Arc::ptr_eq(&initial.plugins, &idle.plugins));
        assert_eq!(idle.selected, Some(2));

        edit_track(&st, 1, |track| track.volume_db = -6.0).unwrap();
        let mixer = snapshot(&st);
        assert!(!initial.tracks.same_version(&mixer.tracks));
        assert!(initial.tracks[1].same_version(&mixer.tracks[1]));
        assert!(initial.tracks[0].clips.same_version(&mixer.tracks[0].clips));
        assert_eq!(initial.tracks[0].volume_db, 0.0);
        set_notes(&st, first, vec![note(61)], None).unwrap();
        let edited = snapshot(&st);
        assert!(!mixer.tracks[0].clips.same_version(&edited.tracks[0].clips));
        assert!(mixer.tracks[0].clips[1]
            .notes
            .same_version(&edited.tracks[0].clips[1].notes));
        assert_eq!(mixer.tracks[0].clips[0].notes[0].key, 60);
        assert_eq!(edited.tracks[0].clips[0].notes[0].key, 61);
        assert_eq!(undo(&st), Some("Edit notes"));
        assert!(snapshot(&st).tracks.same_version(&mixer.tracks));
        assert_eq!(redo(&st), Some("Edit notes"));
        assert!(snapshot(&st).tracks.same_version(&edited.tracks));

        set_envelope(
            &st,
            1,
            Param::Pan,
            vec![Bp {
                beat: 0.0,
                value: 0.2,
                curve: 0.0,
            }],
            None,
        )
        .unwrap();
        assert!(!snapshot(&st).overridden);
        set_param(&st, 1, Param::Pan, 0.7).unwrap();
        let overridden = snapshot(&st);
        assert!(overridden.overridden);
        lock(&st).save_project().unwrap();
        let mut file = projects::read(&dir).unwrap();
        file.tracks[0].clips[0].notes[0].key = 67;
        projects::write(&dir, &file).unwrap();
        lock(&st).open_project(dir.clone()).unwrap();
        let reopened = snapshot(&st);
        assert_eq!(overridden.tracks.len(), reopened.tracks.len());
        assert_eq!(overridden.folder, reopened.folder);
        assert!(!overridden.tracks.same_version(&reopened.tracks));
        assert_eq!(overridden.tracks[0].clips[0].notes[0].key, 61);
        assert_eq!(reopened.tracks[0].clips[0].notes[0].key, 67);
        assert!(reopened.overridden);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gui_wakes_after_unlock_for_edits_events_and_queued_requests_but_not_idle_reads() {
        use crate::studio::{lock, on_change, poll, select, snapshot, start_play, stop};
        let dir = projects::scratch("studio-wake");
        let st = Arc::new(Mutex::new(studio(dir.clone())));
        let (sent, seen) = mpsc::channel();
        let weak = Arc::downgrade(&st);
        on_change(&st, move || {
            let shared = weak.upgrade().unwrap();
            assert!(
                shared.try_lock().is_ok(),
                "wake callbacks can safely access the studio"
            );
            sent.send(()).unwrap();
        });
        let woke = || {
            seen.recv_timeout(Duration::from_secs(2))
                .expect("event woke the GUI")
        };
        snapshot(&st);
        poll(&st);
        assert!(seen.try_recv().is_err());
        select(&st, 1);
        woke();
        select(&st, 1);
        assert!(seen.try_recv().is_err());
        lock(&st).attach(crate::rig::Rig::without_stream().unwrap());
        woke();
        start_play(&st).unwrap();
        woke();
        stop(&st);
        woke();
        stop(&st);
        assert!(seen.try_recv().is_err());
        crate::studio::toggle_mute(&st, 1).unwrap();
        woke();
        let other = st.clone();
        let saved = std::thread::spawn(move || request(&other, Op::Save));
        woke();
        poll(&st);
        saved.join().unwrap().unwrap();
        woke();
        snapshot(&st);
        poll(&st);
        assert!(seen.try_recv().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_project_saves_reopens_and_saves_as_with_its_audio() {
        let root = projects::scratch("studio-roundtrip");
        let a = root.join("Song");
        std::fs::create_dir_all(&a).unwrap();
        wav::write(
            &a.join("Take 1.wav"),
            &wav::Audio {
                sample_rate: 48_000,
                channels: vec![vec![0.1; 4800]],
            },
        )
        .unwrap();
        let mut s = studio(a.clone());
        s.session.tracks[0].clips.push(Clip {
            id: 1,
            name: "Take 1".into(),
            file: "Take 1.wav".into(),
            start: 2.0,
            offset: 0.0,
            length: 0.1,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        s.session.next_clip = 1;
        s.session.transport.tempo = 97.0;
        s.save();
        assert!(s.project.dirty);
        s.save_project().unwrap();
        assert!(!s.project.dirty);

        let mut t = studio(root.join("Other"));
        t.open_project(a.clone()).unwrap();
        assert_eq!(t.session.transport.tempo, 97.0);
        assert_eq!(t.tracks()[0].clips[0].start, 2.0);
        assert!(t.media.contains_key("Take 1.wav"), "the clips' audio loads");
        assert!(
            t.history.can_undo().is_none(),
            "opening is not an undo step"
        );
        assert!(t.open_project(root.join("nothing")).is_err());

        let b = root.join("Song v2");
        t.save_as(b.clone()).unwrap();
        assert_eq!(t.dir, b);
        assert!(b.join("Take 1.wav").is_file(), "the audio is copied");
        assert_eq!(projects::read(&b).unwrap().transport.tempo, 97.0);
        assert!(
            t.save_as(a).is_err(),
            "a folder with a project in it is refused"
        );
    }

    #[test]
    fn a_collected_project_moves_with_its_audio_model_and_ir() {
        use crate::models::replica::{self, Load};
        let root = projects::scratch("studio-collect");
        let catalog = Arc::new(vec![bitdepth_plugins::PluginInfo {
            id: bitdepth_plugins::PluginId::Bundle("/P/BitdepthReplica.vst3".into()),
            name: "BitdepthReplica".into(),
            vendor: "Bitdepth Audio".into(),
            format: bitdepth_plugins::Format::Vst3,
            kind: bitdepth_plugins::Kind::Effect,
        }]);
        let (song, outside) = (root.join("Song"), root.join("Elsewhere"));
        std::fs::create_dir_all(&song).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let audio = wav::Audio {
            sample_rate: 48_000,
            channels: vec![vec![0.1; 4800]],
        };
        wav::write(&song.join("Take 1.wav"), &audio).unwrap();
        let (model, ir) = (outside.join("Amp.nam"), outside.join("Room.wav"));
        std::fs::write(&model, b"model").unwrap();
        wav::write(&ir, &audio).unwrap();

        let mut s = studio(song.clone());
        s.catalog = catalog.clone();
        s.session.tracks[0].clips.push(Clip {
            id: 1,
            name: "Take 1".into(),
            file: "Take 1.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: 0.1,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
            gain_db: 0.0,
        });
        let mut amp: crate::session::Insert = serde_json::from_value(serde_json::json!(
            {"uid": 7, "plugin": "/P/BitdepthReplica.vst3", "name": "Replica"}
        ))
        .unwrap();
        amp.state = replica::chunk(&Load {
            model: Some(&model),
            ir: Some(&ir),
        })
        .into();
        s.session.tracks[0].inserts.push(amp);
        s.session.next_clip = 2;
        s.save();

        let collected = root.join("Collected");
        let report = s.collect_as(collected.clone()).unwrap();
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        assert_eq!(report.copied.len(), 2);

        // Another machine: the originals are gone and the folder sits elsewhere.
        std::fs::remove_dir_all(&outside).unwrap();
        std::fs::remove_dir_all(&song).unwrap();
        let moved = root.join("Moved");
        std::fs::rename(&collected, &moved).unwrap();

        let mut t = studio(root.join("Other"));
        t.catalog = catalog;
        t.open_project(moved.clone()).unwrap();
        assert!(t.media.contains_key("Take 1.wav"), "the clip's audio loads");
        let paths = replica::paths(&t.session.tracks[0].inserts[0].state).unwrap();
        assert_eq!(paths.model, Some(moved.join("Models/Amp.nam")));
        assert_eq!(paths.ir, Some(moved.join("Models/Room.wav")));
        assert_eq!(std::fs::read(paths.model.unwrap()).unwrap(), b"model");
        assert!(paths.ir.unwrap().is_file());
    }

    #[test]
    fn new_projects_come_from_templates() {
        let root = projects::scratch("studio-new");
        let templates = root.join("Templates");
        let mut s = studio(root.join("Song"));
        s.session.transport = Transport {
            tempo: 140.0,
            ..Transport::default()
        };
        s.save_template(&templates, "Fast").unwrap();
        assert!(s.save_template(&templates, "a/b").is_err());
        s.new_project(&root, None, &templates, template::DEFAULT)
            .unwrap();
        assert_eq!(s.dir, root.join("Untitled"));
        assert_eq!(
            s.session
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Audio)
                .count(),
            4
        );
        assert_eq!(
            s.session
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Return)
                .count(),
            2
        );
        assert!(
            root.join("Untitled").join(SESSION).is_file(),
            "a new project is saved at once"
        );
        s.new_project(&root, None, &templates, "Fast").unwrap();
        assert_eq!(s.dir, root.join("Untitled 2"));
        assert_eq!(s.session.transport.tempo, 140.0);
        assert!(s.new_project(&root, None, &templates, "Missing").is_err());
    }

    #[test]
    fn unsaved_work_is_journalled_and_recovered() {
        let dir = projects::scratch("studio-recover");
        let mut s = studio(dir.clone());
        s.save_project().unwrap();
        s.session.transport.tempo = 133.0;
        s.save();
        s.project.journal = recovery::Journal::default();
        s.tick_project();
        recovery::settle(&dir);
        let journal = recovery::pending(&dir).expect("the change is journalled");
        assert_eq!(journal.transport.tempo, 133.0);

        // A crashed run's journal, offered at the next launch and taken.
        let mut t = studio(dir.clone());
        t.adopt(projects::read(&dir).unwrap());
        assert_eq!(t.session.transport.tempo, 120.0);
        t.project.offer = recovery::pending(&dir);
        t.recover(true);
        assert_eq!(t.session.transport.tempo, 133.0);
        assert!(t.project.dirty, "recovered work is unsaved until saved");
        t.save_project().unwrap();
        assert!(
            recovery::pending(&dir).is_none(),
            "saving retires the journal"
        );
    }

    #[test]
    fn an_import_lands_at_its_beat_converted_to_the_session_rate() {
        let root = projects::scratch("studio-import");
        let project = root.join("Song");
        std::fs::create_dir_all(&project).unwrap();
        let src = root.join("loop.wav");
        wav::write(
            &src,
            &wav::Audio {
                sample_rate: 44_100,
                channels: vec![vec![0.2; 44_100], vec![0.1; 44_100]],
            },
        )
        .unwrap();
        let st: Shared = Arc::new(Mutex::new(studio(project.clone())));
        let id = import(&st, &src, Some(1), 8.0).unwrap();
        let s = crate::studio::lock(&st);
        let c = &s.session.tracks[0].clips[0];
        assert_eq!((c.id, c.start, c.name.as_str()), (id, 8.0, "loop"));
        assert!(
            (c.length - 1.0).abs() < 1e-9,
            "a second at 44.1 kHz is a second at 48 kHz"
        );
        assert_eq!(s.media[&c.file].audio.frames() as usize, 48_000);
        assert!(s.project.dirty);
        drop(s);
        // No track: a new audio track named after the file.
        import(&st, &src, None, 0.0).unwrap();
        let s = crate::studio::lock(&st);
        let t = s
            .session
            .tracks
            .iter()
            .find(|t| t.name == "loop")
            .expect("a new track");
        assert_eq!((t.kind, t.clips.len()), (Kind::Audio, 1));
        drop(s);
        assert!(
            import(&st, &src, Some(2), 0.0).is_err(),
            "a return takes no clips"
        );
    }

    #[test]
    fn launch_skips_an_unreadable_project_and_leaves_it_alone() {
        let root = projects::scratch("studio-launch");
        let (bad, good) = (root.join("Bad"), root.join("Good"));
        projects::write(
            &good,
            &Session {
                next: 5,
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join(SESSION), b"garbage{").unwrap();
        let (dir, file, problem) = launch_project(&[bad.clone(), good.clone()], &root).unwrap();
        assert_eq!((dir, file.next), (good, 5), "the next recent project opens");
        assert!(
            problem.is_some_and(|p| p.contains("Bad")),
            "and why the first did not"
        );
        assert_eq!(
            std::fs::read(bad.join(SESSION)).unwrap(),
            b"garbage{",
            "untouched"
        );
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
        s.new_project(
            &root,
            Some(root.join("Here")),
            &root.join("Templates"),
            template::DEFAULT,
        )
        .unwrap();
        assert_eq!(s.dir, root.join("Here"));
        assert!(root.join("Here").join(SESSION).is_file());
        assert!(
            s.new_project(
                &root,
                Some(root.join("Here")),
                &root.join("Templates"),
                template::DEFAULT
            )
            .is_err(),
            "not over a project"
        );
    }
}
