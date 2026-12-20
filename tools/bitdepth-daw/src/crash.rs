//! Opt-in crash reports. A panic hook writes a plain-text report to
//! `~/Library/Application Support/Bitdepth/Crashes/` (version, build,
//! macOS version, the panic and its backtrace, the plugins loaded and the
//! last commands run) and leaves a `pending` file naming it.
//!
//! The running marker (`projects/recovery.rs`, removed on a clean quit)
//! says whether the last run crashed: a panic that was caught (a plugin's,
//! say) and followed by a clean quit is not offered. A crash with no panic
//! report (a signal, as when a plugin's native code faults) is offered as
//! macOS's own report from `~/Library/Logs/DiagnosticReports`.
//!
//! At launch the user is asked "Send crash report?". Nothing is sent
//! without that yes; until a report endpoint exists, yes reveals the
//! report in Finder to attach by hand.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Instant;

use eframe::egui::{self, RichText};

use crate::session::Track;
use crate::theme::*;

/// The breadcrumbs kept: the last commands before a crash.
const BREADCRUMBS: usize = 32;
/// The file naming the latest report.
const PENDING: &str = "pending";

static TRAIL: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// The loaded plugins, by insert uid (compared without allocating).
static PLUGINS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
static STARTED: OnceLock<Instant> = OnceLock::new();

pub fn dir() -> PathBuf {
    crate::projects::support().join("Crashes")
}

/// What a report says.
pub struct Report {
    pub version: String,
    pub build: String,
    pub macos: String,
    /// Seconds since 1970.
    pub time: u64,
    /// Seconds since launch.
    pub uptime: f64,
    pub thread: String,
    pub message: String,
    pub location: String,
    pub backtrace: String,
    pub plugins: Vec<String>,
    pub breadcrumbs: Vec<String>,
}

impl Report {
    pub fn text(&self) -> String {
        let list = |items: &[String]| {
            if items.is_empty() {
                "  (none)\n".to_string()
            } else {
                items.iter().map(|i| format!("  {i}\n")).collect()
            }
        };
        format!(
            "Bloom crash report\n\n\
             Version:   {}\nBuild:     {}\nmacOS:     {}\nTime:      {}\nUptime:    {:.1} s\nThread:    {}\n\n\
             Panic: {}\n  at {}\n\nPlugins loaded:\n{}\nLast commands (oldest first):\n{}\nBacktrace:\n{}\n",
            self.version,
            self.build,
            self.macos,
            utc(self.time),
            self.uptime,
            self.thread,
            self.message,
            self.location,
            list(&self.plugins),
            list(&self.breadcrumbs),
            self.backtrace.trim_end(),
        )
    }
}

/// `secs` since 1970 as `YYYY-MM-DD HH:MM:SS UTC` (days to civil date:
/// Howard Hinnant's algorithm).
pub fn utc(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Note a step the user took (a command run), for the next report.
pub fn breadcrumb(what: &str) {
    let at = STARTED.get().map_or(0.0, |t| t.elapsed().as_secs_f64());
    if let Ok(mut trail) = TRAIL.lock() {
        if trail.len() == BREADCRUMBS {
            trail.pop_front();
        }
        trail.push_back(format!("{at:>8.1} s  {what}"));
    }
}

/// Note the plugins on `tracks`' inserts (cheap when nothing changed).
pub fn note_plugins(tracks: &[Track]) {
    let Ok(mut known) = PLUGINS.lock() else {
        return;
    };
    let mut uids = tracks.iter().flat_map(|t| t.inserts.iter().map(|i| i.uid));
    if uids.clone().count() == known.len() && known.iter().all(|(uid, _)| uids.next() == Some(*uid))
    {
        return;
    }
    *known = tracks
        .iter()
        .flat_map(|t| {
            t.inserts.iter().map(move |i| {
                (
                    i.uid,
                    format!(
                        "{} ({}) on {}",
                        i.name,
                        if i.vendor.is_empty() {
                            &i.plugin
                        } else {
                            &i.vendor
                        },
                        t.name
                    ),
                )
            })
        })
        .collect();
}

/// What the panicking thread itself takes down: the panic's words and
/// place and the stack's frames, unresolved. Finding the frames' names
/// (reading debug information, tens of milliseconds and many allocations)
/// and writing the files are the reporter thread's work: the panic may be
/// on the audio thread, which the engine carries on from.
pub struct Caught {
    time: u64,
    uptime: f64,
    thread: String,
    message: String,
    location: String,
    backtrace: std::backtrace::Backtrace,
}

impl Caught {
    fn now(info: &std::panic::PanicHookInfo<'_>) -> Caught {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(not text)".into());
        let location = info.location();
        Caught::here(
            message,
            location.map_or_else(|| "unknown".into(), |l| l.to_string()),
        )
    }

    /// Never inlined, so the frames it captures begin at its own name
    /// whatever the build folds together around it.
    #[inline(never)]
    fn here(message: String, location: String) -> Caught {
        Caught {
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            uptime: STARTED.get().map_or(0.0, |t| t.elapsed().as_secs_f64()),
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string(),
            message,
            location,
            backtrace: std::backtrace::Backtrace::force_capture(),
        }
    }

    /// The whole report (on the reporter thread).
    fn report(self) -> Report {
        Report {
            version: env!("CARGO_PKG_VERSION").into(),
            build: env!("BITDEPTH_GIT").into(),
            #[cfg(not(target_arch = "wasm32"))]
            macos: bitdepth_update::macos::version(),
            #[cfg(target_arch = "wasm32")]
            macos: "WebAssembly".into(),
            time: self.time,
            uptime: self.uptime,
            thread: self.thread,
            message: self.message,
            location: self.location,
            backtrace: self.backtrace.to_string(),
            // try_lock: the panic may have struck while one was held.
            plugins: PLUGINS
                .try_lock()
                .map(|p| p.iter().map(|(_, l)| l.clone()).collect())
                .unwrap_or_default(),
            breadcrumbs: TRAIL
                .try_lock()
                .map(|t| t.iter().cloned().collect())
                .unwrap_or_default(),
        }
    }
}

/// Panics waiting for the reporter at once; one more is dropped (the
/// first say what went wrong).
const WAITING: usize = 8;
/// How long a panic that ends the process waits for its report.
const LAST_WORDS: std::time::Duration = std::time::Duration::from_secs(5);

/// What was caught, and whom to tell once its report is written.
type Handed = (Caught, Option<std::sync::mpsc::SyncSender<()>>);

/// The thread that turns what was caught into reports.
pub struct Reporter(std::sync::mpsc::SyncSender<Handed>);

impl Reporter {
    /// Start it; each report goes to `write`.
    pub fn start(write: impl Fn(Report) + Send + 'static) -> std::io::Result<Reporter> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Handed>(WAITING);
        std::thread::Builder::new()
            .name("bitdepth-crash-report".into())
            .spawn(move || {
                for (caught, written) in rx {
                    write(caught.report());
                    if let Some(written) = written {
                        let _ = written.send(());
                    }
                }
            })?;
        Ok(Reporter(tx))
    }

    /// Hand `caught` over without waiting for the reporter: the caller
    /// does no more than this. With `last_words` the caller's panic ends
    /// the process, so it waits (so long, at most) until the report is
    /// written.
    pub fn hand(&self, caught: Caught, last_words: bool) {
        if !last_words {
            let _ = self.0.try_send((caught, None));
            return;
        }
        let (written, wait) = std::sync::mpsc::sync_channel(1);
        if self.0.try_send((caught, Some(written))).is_ok() {
            let _ = wait.recv_timeout(LAST_WORDS);
        }
    }
}

/// Install the panic hook (the default hook still prints to stderr).
///
/// The panicking thread captures and hands over ([`Caught`]); the report
/// is resolved and written by the reporter thread. What that leaves: a
/// panic on the main thread unwinds out of `main` and ends the process, so
/// that thread waits for its report; a panic on any other thread (the
/// audio thread's is caught by the engine) leaves the process running and
/// does not wait, so its report is lost only if the process is killed in
/// the moment before the reporter has written it. A crash that leaves no
/// report of ours is still offered as macOS's own (see the module).
pub fn install() {
    STARTED.get_or_init(Instant::now);
    let write = |report: Report| {
        if let Err(e) = save(&dir(), &report) {
            eprintln!("could not write the crash report: {e}");
        }
    };
    let reporter = match Reporter::start(write) {
        Ok(reporter) => reporter,
        Err(e) => {
            eprintln!("no crash reports: could not start their thread: {e}");
            return;
        }
    };
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let last_words = std::thread::current().name() == Some("main");
        reporter.hand(Caught::now(info), last_words);
        previous(info);
    }));
}

/// Write `report` into `dir` and point `pending` at it.
pub fn save(dir: &Path, report: &Report) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        "Bitdepth-{}-{}.txt",
        report.time,
        std::process::id()
    ));
    // A panic often brings a second one (a lock it poisoned) in the same
    // second: append, so the first, which says what went wrong, is kept.
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(report.text().as_bytes())?;
    std::fs::write(dir.join(PENDING), path.to_string_lossy().as_bytes())?;
    Ok(path)
}

/// At launch (before this run marks itself running): the report to offer
/// for the last run, if it crashed. `since` is when that run started (the
/// marker's time); `native` is where macOS keeps its own reports.
pub fn last_crash(dir: &Path, crashed_since: Option<SystemTime>, native: &Path) -> Option<PathBuf> {
    let pending = dir.join(PENDING);
    let ours = std::fs::read_to_string(&pending).ok().map(PathBuf::from);
    let _ = std::fs::remove_file(&pending);
    let since = crashed_since?;
    if let Some(p) = ours.filter(|p| p.is_file()) {
        return Some(p);
    }
    let entries = std::fs::read_dir(native).ok()?;
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("Bloom"))
                && p.extension().is_some_and(|x| x == "ips" || x == "crash")
        })
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .filter(|(t, _)| *t >= since)
        .max()
        .map(|(_, p)| p)
}

/// When the last run started, if it did not quit cleanly.
pub fn crashed_since() -> Option<SystemTime> {
    std::fs::metadata(crate::projects::recovery::marker())
        .ok()?
        .modified()
        .ok()
}

/// macOS's crash reports for this user.
pub fn native_reports() -> PathBuf {
    crate::projects::home().join("Library/Logs/DiagnosticReports")
}

/// The launch question, while unanswered.
pub struct Offer {
    report: Option<PathBuf>,
}

impl Offer {
    pub fn new(report: Option<PathBuf>) -> Offer {
        Offer { report }
    }

    /// Whether a report waits to be offered.
    pub fn pending(&self) -> bool {
        self.report.is_some()
    }

    /// Ask; returns an error to show if revealing the report failed.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<String> {
        let path = self.report.clone()?;
        let mut answer = None;
        egui::Window::new("Bloom quit unexpectedly").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label("Send a crash report?");
            ui.label(RichText::new("It holds Bitdepth's version, your macOS version, what went wrong and the plugins that were loaded. No audio or project files.").small().color(DIM));
            ui.label(RichText::new("Reports cannot be sent from the app yet: Send shows the file in Finder so you can attach it.").small().color(DIM));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Send report…").clicked() {
                    answer = Some(true);
                }
                if ui.button("Don't send").clicked() {
                    answer = Some(false);
                }
            });
        });
        let send = answer?;
        self.report = None;
        if !send {
            return None;
        }
        crate::finder::reveal(&path).err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn report() -> Report {
        Report {
            version: "0.2.0".into(),
            build: "v0.5.0-35-gdd868cf0".into(),
            macos: "14.6.1".into(),
            time: 1_764_457_512,
            uptime: 93.4,
            thread: "main".into(),
            message: "index out of bounds".into(),
            location: "src/graph.rs:12:5".into(),
            backtrace: "   0: bitdepth::graph::run\n".into(),
            plugins: vec!["Tolex (Bitdepth Audio) on Guitar".into()],
            breadcrumbs: vec![],
        }
    }

    #[test]
    fn a_report_reads_plainly_with_every_field() {
        let text = report().text();
        for want in [
            "Version:   0.2.0",
            "Build:     v0.5.0-35-gdd868cf0",
            "macOS:     14.6.1",
            "Time:      2025-11-29 23:05:12 UTC",
            "Uptime:    93.4 s",
            "Thread:    main",
            "Panic: index out of bounds\n  at src/graph.rs:12:5",
            "Plugins loaded:\n  Tolex (Bitdepth Audio) on Guitar\n",
            "Last commands (oldest first):\n  (none)\n",
            "Backtrace:\n   0: bitdepth::graph::run\n",
        ] {
            assert!(text.contains(want), "missing {want:?} in\n{text}");
        }
    }

    #[test]
    fn utc_dates_are_civil_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc(4_107_542_399), "2100-02-28 23:59:59 UTC");
    }

    #[test]
    fn a_crashed_run_offers_its_report_and_a_clean_one_offers_nothing() {
        let root = crate::projects::scratch("crash-offer");
        let (dir, native) = (root.join("Crashes"), root.join("DiagnosticReports"));
        std::fs::create_dir_all(&native).unwrap();
        let path = save(&dir, &report()).unwrap();
        let start = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(last_crash(&dir, Some(start), &native), Some(path.clone()));
        assert_eq!(last_crash(&dir, Some(start), &native), None, "offered once");
        save(&dir, &report()).unwrap();
        assert_eq!(
            last_crash(&dir, None, &native),
            None,
            "a caught panic, then a clean quit"
        );
        assert!(!dir.join(PENDING).exists());
        // A crash without a panic: macOS's own report, if it is from that run.
        std::fs::write(native.join("Bloom-2026-11-29-120000.ips"), "{}").unwrap();
        std::fs::write(native.join("Other-2026-11-29-120000.ips"), "{}").unwrap();
        assert_eq!(
            last_crash(&dir, Some(start), &native),
            Some(native.join("Bloom-2026-11-29-120000.ips"))
        );
        assert_eq!(
            last_crash(
                &dir,
                Some(SystemTime::now() + Duration::from_secs(60)),
                &native
            ),
            None,
            "older than the run"
        );
    }

    /// The panicking thread's part ends at the hand-over: it returns while
    /// the reporter is still held at writing, and the report that comes
    /// names the thread that panicked and its frames by name.
    #[test]
    fn a_panic_is_handed_over_and_reported_by_another_thread() {
        use std::sync::mpsc;
        let (reports, written) = mpsc::channel::<(Report, Option<String>)>();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let reporter = Reporter::start(move |report| {
            let _ = held.lock().unwrap().recv();
            let by = std::thread::current().name().map(str::to_string);
            reports.send((report, by)).unwrap();
        })
        .unwrap();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let caught = Caught::here("index out of bounds".into(), "graph.rs:12:5".into());
                reporter.hand(caught, false);
                // Back from the hand-over with nothing written yet.
                assert!(written.try_recv().is_err());
                release.send(()).unwrap();
                let (report, by) = written.recv().unwrap();
                assert_eq!(by.as_deref(), Some("bitdepth-crash-report"));
                assert_eq!(report.thread, "audio");
                assert_eq!(report.message, "index out of bounds");
                // v0 symbols demangle an inherent method as `<Type>::here`,
                // legacy ones as `Type::here`: either names the frame.
                assert!(
                    report
                        .backtrace
                        .contains("<bitdepth_daw::crash::Caught>::here")
                        || report
                            .backtrace
                            .contains("bitdepth_daw::crash::Caught::here"),
                    "the frames are the panicking thread's, named:\n{}",
                    report.backtrace
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A panic that ends the process is back from the hand-over only once
    /// its report is written.
    #[test]
    fn last_words_wait_for_the_report() {
        let written = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = written.clone();
        let reporter = Reporter::start(move |_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .unwrap();
        reporter.hand(Caught::here("x".into(), "y".into()), true);
        assert!(written.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn breadcrumbs_keep_the_latest() {
        for i in 0..BREADCRUMBS + 5 {
            breadcrumb(&format!("step {i}"));
        }
        let trail = TRAIL.lock().unwrap();
        assert_eq!(trail.len(), BREADCRUMBS);
        assert!(trail
            .back()
            .unwrap()
            .ends_with(&format!("step {}", BREADCRUMBS + 4)));
    }
}
