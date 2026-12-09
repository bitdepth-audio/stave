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
/// for a moment after a file is written: that refusal is waited out for
/// up to [`BUSY`], then reported.
#[cfg(windows)]
fn replace(from: &Path, to: &Path, _dir: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    let began = std::time::Instant::now();
    loop {
        // SAFETY: both are NUL-terminated wide strings that outlive the call.
        let moved = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved != 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        let held = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION]
            .iter()
            .any(|code| e.raw_os_error() == Some(*code as i32));
        if !held || began.elapsed() >= BUSY {
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// How long a save waits for another program to let go of the file it replaces.
#[cfg(windows)]
const BUSY: std::time::Duration = std::time::Duration::from_secs(2);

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

    /// A virus scanner or an indexer opens a file that was just written,
    /// for a moment and without sharing it for deletion; a save that
    /// lands in that moment must still replace the file.
    #[cfg(windows)]
    #[test]
    fn a_write_waits_out_a_reader_that_does_not_share_the_file() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let dir = crate::projects::scratch("atomic-shared");
        let p = dir.join("session.json");
        write(&p, b"old").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&p)
            .unwrap();
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        write(&p, b"new").unwrap();
        scanner.join().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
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
