//! The console of a windowed program. On Windows `bitdepth.exe` is built
//! for the GUI subsystem, so double-clicking it opens no console window;
//! started from a terminal it has no standard streams of its own, and
//! [`attach`] gives it the terminal's, so `--help`, `devices` and a
//! headless run print there. Streams the caller redirected (a pipe, a
//! file) are inherited either way and are left as they are. Elsewhere a
//! program always has its caller's streams.
//!
//! What attaching does not change: cmd and PowerShell do not wait for a
//! GUI-subsystem program. The prompt returns at once, what Bloom prints
//! lands after it, and its exit code is not the shell's. A caller that
//! needs either waits for it explicitly (`start /wait Bloom.exe …` in
//! cmd, whose errorlevel is then Bloom's exit code) or gives it a pipe
//! (a script, Git Bash, `Bloom.exe … | Out-Host` in PowerShell). An
//! attached Bloom is one of the console's programs all the same: a
//! Ctrl+C the console sends its programs ends it.
//! `tests/windows_exe.rs` holds each of these to a real console.
//!
//! A console program such a process starts (curl, a build tool) would
//! open a console window of its own: [`quiet`] starts it without one.

use std::process::Command;

/// Write to the console this process was started from, if there is one.
#[cfg(windows)]
pub fn attach() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: no arguments but a constant; failing (no parent console: a
    // launch from Explorer) leaves the process as it was.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
pub fn attach() {}

/// `program`, to be started without a console window of its own (its
/// output is read through pipes).
#[cfg(windows)]
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// `program`: only Windows gives a child a console window.
#[cfg(not(windows))]
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(program)
}
