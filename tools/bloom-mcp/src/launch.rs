//! Starting a headless Bloom when none is listening: which binary, the
//! flags that keep it apart from the user's window (its own settings
//! folder, a scratch project, no audio device), waiting until its API
//! answers, and stopping it — only ever the one this process started.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// How long a starting Bloom may take to answer (the first launch scans
/// every installed plugin).
const START: Duration = Duration::from_secs(120);

/// The pid of the Bloom this process started (0: none), for the signal handler.
static CHILD: AtomicI32 = AtomicI32::new(0);

/// How to start Bloom.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The binary (`--bloom`), else found (see [`find`]).
    pub binary: Option<PathBuf>,
    /// Its settings folder (`--profile`), else `Headless` in Bloom's own ([`default_profile`]).
    pub profile: Option<PathBuf>,
    /// Use the Mac's audio device (`--with-audio`); by default it has none.
    pub audio: bool,
}

/// The program Bloom ships as: `Bloom` in Bloom.app, `Bloom.exe` in the
/// Windows zip, `bloom` in the Linux tarball (`scripts/ship`).
const SHIPPED: &str = if cfg!(any(target_os = "macos", windows)) {
    "Bloom"
} else {
    "bloom"
};

/// Where Bloom might be, in order: the download this binary ships in
/// (`Bloom.app/Contents/MacOS/bloom-mcp` next to `Bloom`; on Windows
/// `bloom-mcp.exe` next to `Bloom.exe`, on Linux `bloom-mcp` next to
/// `bloom`), the installed app, then a
/// development build (`bitdepth` beside this binary or in this
/// workspace's target folder).
pub fn candidates(exe: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let program = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut c = Vec::new();
    if let Some(dir) = exe.and_then(Path::parent) {
        c.push(dir.join(program(SHIPPED)));
    }
    c.push(PathBuf::from(
        "/Applications/Bloom.app/Contents/MacOS/Bloom",
    ));
    if let Some(h) = home {
        c.push(h.join("Applications/Bloom.app/Contents/MacOS/Bloom"));
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        c.push(dir.join(program("bitdepth")));
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    c.push(workspace.join("release").join(program("bitdepth")));
    c.push(workspace.join("debug").join(program("bitdepth")));
    c
}

/// The Bloom binary to start.
pub fn find(given: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = given {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(format!("--bloom {}: no such file", p.display()))
        };
    }
    let exe = std::env::current_exe().ok();
    let home = std::env::var_os(HOME).map(PathBuf::from);
    let list = candidates(exe.as_deref(), home.as_deref());
    list.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        let tried: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
        format!("Bloom is not installed: install Bloom.app in /Applications, or pass --bloom PATH (looked in {})", tried.join(", "))
    })
}

/// The variable that names the user's home folder.
const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// The default headless settings folder: `Headless` inside Bloom's own
/// settings folder (`tools/bitdepth-daw/src/projects/dirs.rs` has the
/// same table), so a headless Bloom never shares the window's settings.
pub fn default_profile() -> PathBuf {
    profile_in(|v| std::env::var_os(v))
}

/// A set variable that names a folder (an empty one names none).
fn folder(var: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    var(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home_in(var: &impl Fn(&str) -> Option<OsString>) -> PathBuf {
    folder(var, HOME).unwrap_or_else(std::env::temp_dir)
}

#[cfg(target_os = "macos")]
fn profile_in(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    home_in(&var).join("Library/Application Support/Bitdepth/Headless")
}

#[cfg(windows)]
fn profile_in(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    folder(&var, "APPDATA")
        .unwrap_or_else(|| home_in(&var).join("AppData").join("Roaming"))
        .join("Bitdepth")
        .join("Headless")
}

#[cfg(not(any(target_os = "macos", windows)))]
fn profile_in(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    folder(&var, "XDG_CONFIG_HOME")
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_in(&var).join(".config"))
        .join("bitdepth")
        .join("Headless")
}

/// A new scratch project folder (missing until Bloom makes it).
pub fn scratch_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir()
        .join(format!("bloom-mcp-{}-{nanos}", std::process::id()))
        .join("Scratch")
}

/// The arguments a headless start passes.
pub fn args(port: u16, profile: &Path, project: &Path, audio: bool) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "open".into(),
        "--headless".into(),
        "--port".into(),
        port.to_string(),
        "--profile".into(),
        profile.display().to_string(),
        "--project".into(),
        project.display().to_string(),
    ];
    if !audio {
        a.push("--no-audio".into());
    }
    a
}

/// A Bloom this process started.
pub struct Started {
    pub child: Child,
    pub binary: PathBuf,
    pub scratch: PathBuf,
}

/// Start Bloom headless on `port` and wait until `ready` says its API answers.
pub fn start(launch: &Launch, port: u16, ready: impl Fn() -> bool) -> Result<Started, String> {
    let binary = find(launch.binary.as_deref())?;
    let profile = launch.profile.clone().unwrap_or_else(default_profile);
    let scratch = scratch_dir();
    // Bloom's output must not reach stdout: that is the MCP channel.
    let log = || {
        stderr_copy()
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null())
    };
    let mut child = Command::new(&binary)
        .args(args(port, &profile, &scratch, launch.audio))
        .stdin(Stdio::null())
        .stdout(log())
        .stderr(log())
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", binary.display()))?;
    CHILD.store(child.id() as i32, Ordering::SeqCst);
    eprintln!(
        "bloom-mcp: started {} (pid {}) on port {port}",
        binary.display(),
        child.id()
    );
    let began = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            CHILD.store(0, Ordering::SeqCst);
            return Err(format!("Bloom ({}) exited while starting ({status}); its messages are in this server's log", binary.display()));
        }
        if ready() {
            return Ok(Started {
                child,
                binary,
                scratch,
            });
        }
        if began.elapsed() > START {
            stop(&mut child);
            return Err(format!(
                "Bloom ({}) did not answer on port {port} within {} s",
                binary.display(),
                START.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// This process's stderr, for a child to write to.
#[cfg(unix)]
fn stderr_copy() -> std::io::Result<std::os::fd::OwnedFd> {
    std::os::fd::AsFd::as_fd(&std::io::stderr()).try_clone_to_owned()
}

#[cfg(windows)]
fn stderr_copy() -> std::io::Result<std::os::windows::io::OwnedHandle> {
    std::os::windows::io::AsHandle::as_handle(&std::io::stderr()).try_clone_to_owned()
}

/// Stop a Bloom this process started and wait for it: asked first
/// (SIGTERM), killed if it has not ended within 5 s. Windows has no
/// asking, so there it is killed at once.
pub fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: kill(2) with a pid we spawned and still own (not yet waited on).
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(5) {
            if let Ok(Some(_)) = child.try_wait() {
                CHILD.store(0, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    CHILD.store(0, Ordering::SeqCst);
}

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    let pid = CHILD.load(Ordering::SeqCst);
    // SAFETY: kill(2) and _exit(2) are async-signal-safe; pid is a child we started.
    unsafe {
        if pid > 0 {
            libc::kill(pid, libc::SIGTERM);
        }
        libc::_exit(128 + sig);
    }
}

/// On SIGTERM, SIGINT or SIGHUP (the client closing the server), stop
/// the Bloom this process started before exiting. Unix only: elsewhere
/// the started Bloom outlives a server that is killed.
#[cfg(unix)]
pub fn stop_on_signals() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: installing a handler that only calls async-signal-safe functions.
        unsafe {
            libc::signal(
                sig,
                on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
}

#[cfg(not(unix))]
pub fn stop_on_signals() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_bloom_ships_in_comes_first() {
        let c = candidates(
            Some(Path::new(
                "/Applications/Bloom.app/Contents/MacOS/bloom-mcp",
            )),
            Some(Path::new("/var/home-x")),
        );
        assert_eq!(
            c[0],
            Path::new("/Applications/Bloom.app/Contents/MacOS")
                .join(format!("{SHIPPED}{}", std::env::consts::EXE_SUFFIX))
        );
        assert_eq!(
            c[2],
            PathBuf::from("/var/home-x/Applications/Bloom.app/Contents/MacOS/Bloom")
        );
        let dev = Path::new("release").join(format!("bitdepth{}", std::env::consts::EXE_SUFFIX));
        assert!(c.iter().any(|p| p.ends_with(&dev)), "then the dev build");
    }

    #[test]
    fn the_headless_profile_is_inside_blooms_settings_folder() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        #[cfg(target_os = "macos")]
        assert_eq!(
            profile_in(env(&[("HOME", "/u/a")])),
            PathBuf::from("/u/a/Library/Application Support/Bitdepth/Headless")
        );
        #[cfg(windows)]
        assert_eq!(
            profile_in(env(&[
                ("HOME", r"C:\never"),
                ("APPDATA", r"C:\Users\a\AppData\Roaming")
            ])),
            PathBuf::from(r"C:\Users\a\AppData\Roaming\Bitdepth\Headless")
        );
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            assert_eq!(
                profile_in(env(&[("HOME", "/h/a"), ("XDG_CONFIG_HOME", "/cfg")])),
                PathBuf::from("/cfg/bitdepth/Headless")
            );
            assert_eq!(
                profile_in(env(&[("HOME", "/h/a")])),
                PathBuf::from("/h/a/.config/bitdepth/Headless")
            );
        }
    }

    #[test]
    fn headless_starts_are_kept_apart_from_the_window() {
        let a = args(7399, Path::new("/p"), Path::new("/s"), false);
        assert_eq!(
            a,
            [
                "open",
                "--headless",
                "--port",
                "7399",
                "--profile",
                "/p",
                "--project",
                "/s",
                "--no-audio"
            ]
        );
        assert!(
            !args(7399, Path::new("/p"), Path::new("/s"), true).contains(&"--no-audio".to_string())
        );
    }

    #[test]
    fn a_missing_binary_is_a_clear_error() {
        assert!(find(Some(Path::new("/nonexistent/bloom")))
            .unwrap_err()
            .contains("no such file"));
    }
}
