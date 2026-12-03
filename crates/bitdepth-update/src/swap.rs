//! Swapping the staged app in, on quit. `renamex_np(RENAME_SWAP)`
//! exchanges the two folders in one step, so the installed path always
//! holds a whole app (the old or the new, never neither); the old one,
//! now in the staging folder, is then removed.

use std::path::Path;

use crate::stage::Staged;

#[cfg(target_os = "macos")]
pub fn swap(staged: &Staged, installed: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| format!("{} has a NUL in its path", p.display()))
    };
    let (from, to) = (c(&staged.app)?, c(installed)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    if rc != 0 {
        return Err(format!(
            "could not swap in the update: {}",
            std::io::Error::last_os_error()
        ));
    }
    // The old app now sits where the new one was staged.
    let _ = std::fs::remove_dir_all(&staged.app);
    if let Some(dir) = staged.app.parent() {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// Not a Mac: `renamex_np` is macOS-only, and so are Bloom's updates.
#[cfg(not(target_os = "macos"))]
pub fn swap(_staged: &Staged, installed: &Path) -> Result<(), String> {
    Err(format!(
        "cannot swap in {}: in-app updates are macOS-only",
        installed.display()
    ))
}

/// Open `app` once this process has exited (a waiting shell does it, so
/// the new copy never meets the old one still running).
pub fn relaunch(app: &Path) -> Result<(), String> {
    let script = "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$2\"";
    std::process::Command::new("/bin/sh")
        .args(["-c", script, "relaunch", &std::process::id().to_string()])
        .arg(app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not relaunch Bloom: {e}"))
}
