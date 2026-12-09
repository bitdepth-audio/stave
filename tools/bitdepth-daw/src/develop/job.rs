//! A development job: a build, a validation or a bench, run as a list of
//! steps on its own thread. A step is a command (its output streams into
//! the job's log as it comes, line by line) or work done in Bloom (an
//! install, reading a result). The first step that fails ends the job.
//!
//! Commands run as child processes in their own process group, so a
//! plugin that crashes a checker crashes only the checker, and Cancel
//! stops a command and everything it started.

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Log lines a job keeps; older ones go (a release build of the whole
/// framework prints a few thousand).
const LOG_LINES: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Build,
    Validate,
    Bench,
    Tools,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase", tag = "state", content = "why")]
pub enum Status {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

/// A command to run: program, arguments, folder and environment.
#[derive(Clone, Debug)]
pub struct Run {
    pub program: String,
    pub args: Vec<String>,
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
    /// Keep standard output as the step's result instead of logging it
    /// (a `--json` report).
    pub capture: bool,
}

impl Run {
    pub fn new(program: &str, args: &[&str], dir: PathBuf) -> Run {
        Run {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            dir,
            env: Vec::new(),
            capture: false,
        }
    }

    /// The command as a shell would show it (for the log).
    pub fn line(&self) -> String {
        let quote = |a: &str| {
            if a.contains(' ') || a.is_empty() {
                format!("'{a}'")
            } else {
                a.to_string()
            }
        };
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What it runs, for messages: the command `nice` starts, by file name.
    pub fn name(&self) -> String {
        let program = match (self.program.as_str(), self.args.first().map(String::as_str)) {
            ("nice", Some("-n")) => self.args.get(2).unwrap_or(&self.program),
            _ => &self.program,
        };
        std::path::Path::new(program)
            .file_name()
            .map_or_else(|| program.clone(), |n| n.to_string_lossy().into_owned())
    }
}

/// Work done in Bloom between commands; its error fails the job.
pub type Work = Box<dyn FnOnce(&Job) -> Result<(), String> + Send>;

pub enum Step {
    Run(Run),
    Do(Work),
}

#[derive(Debug)]
struct State {
    status: Status,
    lines: Vec<String>,
    /// Lines dropped from the front (the log's first line is this one).
    dropped: usize,
    /// The last captured standard output.
    stdout: String,
    /// What the job found (a report), for the window and the API.
    result: Option<serde_json::Value>,
    /// The running command's process group.
    group: Option<i32>,
    cancel: bool,
    finished: Option<Duration>,
}

/// One job, shared by its thread, the window and the API.
#[derive(Debug)]
pub struct Job {
    pub id: u32,
    pub kind: Kind,
    /// What it is about ("Contour on Guitar").
    pub title: String,
    /// The insert it serves.
    pub uid: Option<u32>,
    started: Instant,
    state: Mutex<State>,
}

impl Job {
    /// Start `steps` on a thread of their own.
    pub fn start(
        id: u32,
        kind: Kind,
        title: String,
        uid: Option<u32>,
        steps: Vec<Step>,
    ) -> Arc<Job> {
        let job = Arc::new(Job::new(id, kind, title, uid));
        let runner = job.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("develop-{id}"))
            .spawn(move || runner.run(steps));
        if let Err(e) = spawned {
            job.finish(Status::Failed(format!("could not start: {e}")));
        }
        job
    }

    fn new(id: u32, kind: Kind, title: String, uid: Option<u32>) -> Job {
        let state = State {
            status: Status::Running,
            lines: Vec::new(),
            dropped: 0,
            stdout: String::new(),
            result: None,
            group: None,
            cancel: false,
            finished: None,
        };
        Job {
            id,
            kind,
            title,
            uid,
            started: Instant::now(),
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn run(&self, steps: Vec<Step>) {
        for step in steps {
            if self.state().cancel {
                return self.finish(Status::Cancelled);
            }
            let r = match step {
                Step::Run(cmd) => self.command(&cmd),
                Step::Do(work) => work(self),
            };
            if let Err(e) = r {
                let status = if self.state().cancel {
                    Status::Cancelled
                } else {
                    Status::Failed(e.clone())
                };
                if status != Status::Cancelled {
                    self.log(format!("✗ {e}"));
                }
                return self.finish(status);
            }
        }
        self.finish(Status::Done);
    }

    /// Run `cmd` now, its output into the log (a step runs this).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn command(&self, cmd: &Run) -> Result<(), String> {
        self.log(format!("$ {}", cmd.line()));
        let mut c = crate::console::quiet(&cmd.program);
        c.args(&cmd.args)
            .current_dir(&cmd.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.env("PATH", tool_path());
        for (k, v) in &cmd.env {
            c.env(k, v);
        }
        // Bloom's own build settings must not leak into a plugin build.
        c.env_remove("CARGO_TARGET_DIR");
        let mut child = c
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", cmd.program))?;
        let group = child.id() as i32;
        let cancelled = {
            let mut st = self.state();
            st.group = Some(group);
            st.cancel
        };
        if cancelled {
            terminate(group);
        }
        let out = child.stdout.take().expect("piped");
        let err = child.stderr.take().expect("piped");
        let captured = std::thread::scope(|s| {
            s.spawn(|| self.stream(err));
            if cmd.capture {
                let mut text = String::new();
                let _ = BufReader::new(out).read_to_string(&mut text);
                text
            } else {
                self.stream(out);
                String::new()
            }
        });
        let status = child.wait().map_err(|e| e.to_string())?;
        let mut st = self.state();
        st.group = None;
        st.stdout = captured;
        drop(st);
        match status.code() {
            Some(0) => Ok(()),
            Some(code) => Err(format!("{} exited with status {code}", cmd.name())),
            None => Err(format!("{} was stopped by a signal", cmd.name())),
        }
    }

    fn stream(&self, from: impl Read) {
        for line in BufReader::new(from).lines() {
            let Ok(line) = line else { break };
            self.log(line);
        }
    }

    /// Add a line to the log.
    pub fn log(&self, line: String) {
        let line = plain(&line);
        let mut st = self.state();
        st.lines.push(line);
        if st.lines.len() > LOG_LINES {
            let extra = st.lines.len() - LOG_LINES;
            st.lines.drain(..extra);
            st.dropped += extra;
        }
    }

    fn finish(&self, status: Status) {
        let mut st = self.state();
        st.finished = Some(self.started.elapsed());
        let secs = self.started.elapsed().as_secs_f64();
        st.lines.push(match &status {
            Status::Done => format!("done in {secs:.1} s"),
            Status::Cancelled => "cancelled".into(),
            Status::Failed(_) => format!("failed after {secs:.1} s"),
            Status::Running => String::new(),
        });
        st.status = status;
    }

    /// Stop it: the running command's process group gets SIGTERM, and no
    /// further step runs.
    pub fn cancel(&self) {
        let mut st = self.state();
        st.cancel = true;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(g) = st.group {
            terminate(g);
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn command(&self, _cmd: &Run) -> Result<(), String> {
        Err("Plugin development commands are not available in the browser".into())
    }

    pub fn status(&self) -> Status {
        self.state().status.clone()
    }

    pub fn running(&self) -> bool {
        self.status() == Status::Running
    }

    /// Seconds since it started, or how long it took.
    pub fn seconds(&self) -> f64 {
        self.state()
            .finished
            .unwrap_or_else(|| self.started.elapsed())
            .as_secs_f64()
    }

    /// Log lines from line `from` on (counting dropped ones), and the
    /// number of the line after the last.
    pub fn lines(&self, from: usize) -> (Vec<String>, usize) {
        let st = self.state();
        let skip = from.saturating_sub(st.dropped);
        (
            st.lines.iter().skip(skip).cloned().collect(),
            st.dropped + st.lines.len(),
        )
    }

    /// The last captured standard output.
    pub fn stdout(&self) -> String {
        self.state().stdout.clone()
    }

    pub fn set_result(&self, v: serde_json::Value) {
        self.state().result = Some(v);
    }

    pub fn result(&self) -> Option<serde_json::Value> {
        self.state().result.clone()
    }

    /// The job as the API shows it (without its log).
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id, "kind": self.kind, "title": self.title, "uid": self.uid,
            "status": self.status(), "seconds": self.seconds(), "result": self.result(),
        })
    }
}

/// `line` without terminal colour codes (the build host's cargo colours
/// its output) and carriage-return progress redraws.
fn plain(line: &str) -> String {
    let line = line.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ parameters… final byte (@ to ~).
            if chars.next() == Some('[') {
                for f in chars.by_ref() {
                    if ('@'..='~').contains(&f) {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Stop the command `group` leads and everything it started.
#[cfg(unix)]
fn terminate(group: i32) {
    // SAFETY: signals the child's own process group (made with process_group(0)).
    unsafe { libc::kill(-group, libc::SIGTERM) };
}

/// Stop the command `group` (its pid) and its process tree.
#[cfg(windows)]
fn terminate(group: i32) {
    let _ = crate::console::quiet("taskkill")
        .args(["/T", "/F", "/PID", &group.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// PATH for tools: an app started from the Finder gets a bare one, without
/// cargo or Homebrew.
#[cfg(unix)]
fn tool_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut parts: Vec<String> = vec![
        format!("{home}/.cargo/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
    ];
    parts.extend(
        std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .filter(|p| !p.is_empty())
            .map(str::to_string),
    );
    parts.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(str::to_string));
    let mut seen = Vec::new();
    parts.retain(|p| {
        if seen.contains(p) {
            false
        } else {
            seen.push(p.clone());
            true
        }
    });
    parts.join(":")
}

/// PATH for tools: the user's own.
#[cfg(windows)]
fn tool_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn wait(job: &Job) {
        let t = Instant::now();
        while job.running() && t.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[cfg(unix)] // its steps run sh, as Bloom's builds run Unix tools
    fn steps_run_in_order_and_stream_their_output() {
        let dir = std::env::temp_dir();
        let steps = vec![
            Step::Run(Run::new(
                "sh",
                &["-c", "echo one; echo two >&2"],
                dir.clone(),
            )),
            Step::Do(Box::new(|j: &Job| {
                j.log("between".into());
                Ok(())
            })),
            Step::Run(Run {
                capture: true,
                ..Run::new("sh", &["-c", "echo '{\"ok\":1}'"], dir)
            }),
        ];
        let job = Job::start(1, Kind::Build, "test".into(), None, steps);
        wait(&job);
        assert_eq!(job.status(), Status::Done);
        let (lines, _) = job.lines(0);
        let pos = |s: &str| {
            lines
                .iter()
                .position(|l| l == s)
                .unwrap_or_else(|| panic!("{s} in {lines:?}"))
        };
        assert!(pos("one") < pos("between") && pos("two") < pos("between"));
        assert_eq!(job.stdout().trim(), "{\"ok\":1}");
    }

    #[test]
    fn colour_codes_and_progress_redraws_are_dropped() {
        assert_eq!(
            plain("\u{1b}[1m\u{1b}[32m   Compiling\u{1b}[0m stave v0.5.0"),
            "   Compiling stave v0.5.0"
        );
        assert_eq!(
            plain("Building [=>  ] 3/90\rBuilding [==> ] 9/90\r"),
            "Building [==> ] 9/90"
        );
    }

    #[test]
    #[cfg(unix)] // its steps run sh, as Bloom's builds run Unix tools
    fn a_failing_step_ends_the_job() {
        let steps = vec![
            Step::Run(Run::new("sh", &["-c", "exit 3"], std::env::temp_dir())),
            Step::Do(Box::new(|_: &Job| panic!("not reached"))),
        ];
        let job = Job::start(2, Kind::Build, "test".into(), None, steps);
        wait(&job);
        assert_eq!(
            job.status(),
            Status::Failed("sh exited with status 3".into())
        );
    }

    #[test]
    #[cfg(unix)] // its steps run sh, as Bloom's builds run Unix tools
    fn cancel_stops_the_command_and_what_it_started() {
        let steps = vec![Step::Run(Run::new(
            "sh",
            &["-c", "sleep 30 & wait"],
            std::env::temp_dir(),
        ))];
        let job = Job::start(3, Kind::Bench, "test".into(), None, steps);
        std::thread::sleep(Duration::from_millis(200));
        job.cancel();
        wait(&job);
        assert_eq!(job.status(), Status::Cancelled);
        assert!(job.seconds() < 10.0);
    }
}
