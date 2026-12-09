//! The console of a windowed program. On Windows `bitdepth.exe` is built
//! for the GUI subsystem, so double-clicking it opens no console window;
//! started from a terminal it has no standard streams of its own, and
//! [`attach`] gives it the terminal's, so `--help`, `devices` and a
//! headless run print there. Streams the caller redirected (a pipe, a
//! file) are inherited either way and are left as they are. Elsewhere a
//! program always has its caller's streams.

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
