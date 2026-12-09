//! Atomic file writes: the bytes go to a temporary file beside the
//! target, reach the disk (`F_FULLFSYNC` on macOS, which flushes the
//! drive's own cache too), and are renamed over the target; the folder is
//! synced (on Windows, the rename is written through) so the rename itself
//! survives a power cut. A reader sees the old file or the new one, never
//! a torn mix.

use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Write `bytes` to `path` atomically.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let fail = |e: std::io::Error| format!("could not write {}: {e}", path.display());
    let written = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        flush(&f)?;
        drop(f);
        replace(&tmp, path, dir)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(fail)
}

/// Rename `from` over `to` and push the rename to the disk.
#[cfg(not(windows))]
fn replace(from: &Path, to: &Path, dir: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)?;
    flush(&File::open(dir)?)
}

/// Rename `from` over `to` and push the rename to the disk. Windows
/// cannot open a folder as a file to sync it; `MOVEFILE_WRITE_THROUGH`
/// returns only once the rename is on the disk instead.
///
/// Windows refuses the rename while another program holds `to` open
/// without sharing it for deletion, as virus scanners and indexers do
/// for a moment after a file is written. That refusal, and only that
/// one ([`held`]), is waited out: up to [`WAITS`] waits of [`WAIT`],
/// then it is reported. A save runs on the main thread, so a refusal
/// that waiting cannot cure (a read-only file) is reported at once.
#[cfg(windows)]
fn replace(from: &Path, to: &Path, _dir: &Path) -> std::io::Result<()> {
    replace_waiting(from, to, || std::thread::sleep(WAIT))
}

/// [`replace`], waiting by `wait` between tries.
#[cfg(windows)]
fn replace_waiting(from: &Path, to: &Path, mut wait: impl FnMut()) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (source, target) = (wide(from), wide(to));
    let mut waited = 0;
    loop {
        // SAFETY: both are NUL-terminated wide strings that outlive the call.
        let moved = unsafe {
            MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved != 0 {
            return Ok(());
        }
        let refusal = std::io::Error::last_os_error();
        if waited == WAITS || !held(&refusal, to) {
            return Err(refusal);
        }
        wait();
        waited += 1;
    }
}

/// Whether `refusal` of a rename over `to` is another program holding
/// `to` open, which passes, and not something waiting cannot cure.
///
/// A sharing violation is always a hold. "Access denied" is what Windows
/// says for a held file too, and also for a read-only file, a folder in
/// the way and a file this user may not replace: it is a hold only when
/// `to` is a file that is not read-only and asking for the right to
/// delete it (sharing everything) is itself refused as a sharing
/// violation, or is no longer refused (the holder just let go).
#[cfg(windows)]
fn held(refusal: &std::io::Error, to: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let is = |e: &std::io::Error, code: u32| e.raw_os_error() == i32::try_from(code).ok();
    if is(refusal, ERROR_SHARING_VIOLATION) {
        return true;
    }
    if !is(refusal, ERROR_ACCESS_DENIED) {
        return false;
    }
    let replaceable = std::fs::metadata(to)
        .is_ok_and(|target| target.is_file() && !target.permissions().readonly());
    replaceable
        && std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(to)
            .map_or_else(|e| is(&e, ERROR_SHARING_VIOLATION), |_| true)
}

/// How long a save waits between tries for another program to let go of
/// the file it replaces, and how many times (2 s in all).
#[cfg(windows)]
const WAIT: std::time::Duration = std::time::Duration::from_millis(20);
#[cfg(windows)]
const WAITS: u32 = 100;

/// Push a file's data (or a folder's entries) all the way to the disk.
fn flush(f: &File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl on an open descriptor we own; F_FULLFSYNC takes no argument.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_FULLFSYNC) } == 0 {
            return Ok(());
        }
        // Some file systems (network shares, exFAT) refuse F_FULLFSYNC; fsync is what they offer.
    }
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_replaces_the_file_whole_and_leaves_no_temporary() {
        let dir = crate::projects::scratch("atomic");
        let p = dir.join("session.json");
        write(&p, b"old").unwrap();
        write(&p, b"new contents").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new contents");
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["session.json".to_string()]);
    }

    /// A file as a virus scanner or an indexer holds one that was just
    /// written: open for reading, not shared for deletion.
    #[cfg(windows)]
    fn hold(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    /// A save that lands while another program holds the file must
    /// still replace it once that program lets go.
    #[cfg(windows)]
    #[test]
    fn a_write_waits_out_a_reader_that_does_not_share_the_file() {
        let dir = crate::projects::scratch("atomic-shared");
        let (p, new) = (dir.join("session.json"), dir.join("new"));
        write(&p, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        let mut holder = Some(hold(&p));
        let mut waits = 0;
        // The holder lets go during the first wait: no clock decides
        // whether the save met the hold.
        replace_waiting(&new, &p, || {
            waits += 1;
            holder.take();
        })
        .unwrap();
        assert_eq!(waits, 1, "refused once while held, then let through");
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert!(!new.exists(), "the new file was renamed, not copied");
    }

    #[cfg(windows)]
    #[test]
    fn a_write_gives_up_on_a_reader_that_never_lets_go() {
        let dir = crate::projects::scratch("atomic-held");
        let (p, new) = (dir.join("session.json"), dir.join("new"));
        write(&p, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        let _holder = hold(&p);
        let mut waits = 0;
        let refused = replace_waiting(&new, &p, || waits += 1).unwrap_err();
        assert_eq!(waits, WAITS, "every wait was used: {refused}");
        assert_eq!(std::fs::read(&p).unwrap(), b"old");
    }

    /// Windows answers "access denied" for a held file and for a
    /// read-only one alike; only the first is worth waiting for.
    #[cfg(windows)]
    #[test]
    fn a_write_to_a_read_only_file_or_over_a_folder_fails_without_waiting() {
        let dir = crate::projects::scratch("atomic-read-only");
        let (p, new) = (dir.join("session.json"), dir.join("new"));
        write(&p, b"old").unwrap();
        let read_only = |on: bool| {
            let mut permissions = std::fs::metadata(&p).unwrap().permissions();
            permissions.set_readonly(on);
            std::fs::set_permissions(&p, permissions).unwrap();
        };
        read_only(true);
        std::fs::write(&new, b"new").unwrap();
        let no_wait = || panic!("waited for a refusal that waiting cannot cure");
        let refused = replace_waiting(&new, &p, no_wait).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        // And through `write`: the old file stays, no temporary is left.
        assert!(write(&p, b"newer").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"old");
        read_only(false);
        let folder = dir.join("folder");
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        let refused = replace_waiting(&new, &folder, no_wait).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["folder", "new", "session.json"]);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let dir = crate::projects::scratch("atomic-fail");
        let p = dir.join("session.json");
        write(&p, b"old").unwrap();
        // A folder in the way of the rename makes it fail.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(blocked.join("inner")).unwrap();
        assert!(write(&blocked, b"x").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"old");
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }
}
