//! Atomic file writes: the bytes go to a temporary file beside the
//! target, reach the disk (`F_FULLFSYNC` on macOS, which flushes the
//! drive's own cache too), and are renamed over the target; the folder is
//! synced so the rename itself survives a power cut. A reader sees the
//! old file or the new one, never a torn mix.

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
        std::fs::rename(&tmp, path)?;
        flush(&File::open(dir)?)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(fail)
}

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
