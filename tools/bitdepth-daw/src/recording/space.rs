//! The disk space a take needs. Takes are 32-bit float WAVs, so a take
//! writes `sample rate × 4 bytes × channels` (summed over its tracks) a
//! second: 384 kB/s for one stereo track at 48 kHz, 6.1 MB/s for eight
//! stereo tracks at 96 kHz.
//!
//! Two thresholds follow from that rate:
//!
//! - the **floor**, [`RESERVE`] plus [`RESERVE_SECONDS`] of the take: a
//!   running take stops cleanly when free space falls under it, so the
//!   take's headers, the project file, its journal and the system itself
//!   still have room (a Mac with a full startup disk misbehaves well
//!   beyond Bloom);
//! - the **start minimum**, the floor plus [`START_SECONDS`] of the take: a
//!   recording does not start with less, since one that stops within
//!   minutes is no use.

use std::path::Path;

/// Kept free whatever the take's format, bytes.
pub const RESERVE: u64 = 256 << 20;
/// Kept free on top of [`RESERVE`], seconds of the take.
pub const RESERVE_SECONDS: u64 = 60;
/// Room a recording must have to start, beyond the floor, seconds of the take.
pub const START_SECONDS: u64 = 600;

/// What a take of some format costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub bytes_per_second: u64,
}

impl Budget {
    /// A take at `rate` Hz of `channels` channels in all (over every track).
    pub fn of(rate: u32, channels: usize) -> Budget {
        Budget {
            bytes_per_second: u64::from(rate) * 4 * channels as u64,
        }
    }

    /// A running take stops when less than this is free.
    pub fn floor(&self) -> u64 {
        RESERVE + RESERVE_SECONDS * self.bytes_per_second
    }

    /// A recording starts only with this much free.
    pub fn start_minimum(&self) -> u64 {
        self.floor() + START_SECONDS * self.bytes_per_second
    }

    /// Whether a recording of `tracks` tracks may start with `free` bytes
    /// free (`None`: the disk would not say, so the take starts; a failed
    /// write still stops it).
    pub fn check_start(&self, free: Option<u64>, tracks: usize) -> Result<(), String> {
        match free {
            Some(free) if free < self.start_minimum() => Err(format!(
                "not enough disk space to record: {} free, and recording {} here needs at least {} (room for {} minutes, with a reserve). Free up space, then record again.",
                size(free),
                if tracks == 1 { "this track".to_string() } else { format!("these {tracks} tracks") },
                size(self.start_minimum()),
                START_SECONDS / 60,
            )),
            _ => Ok(()),
        }
    }
}

/// `bytes` for a person: "212 MB", "1.4 GB".
pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / f64::from(1 << 20);
    if mb < 1000.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.1} GB", mb / 1024.0)
    }
}

/// Bytes this user can still write on the disk holding `dir`; `None` when
/// the system will not say.
#[cfg(unix)]
pub fn free(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string and `stat` is room for one
    // `statvfs`, both alive for the call.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `statvfs` returned 0, so it filled `stat` in.
    let stat = unsafe { stat.assume_init() };
    // The field widths differ by platform (32-bit block counts on macOS).
    #[allow(clippy::unnecessary_cast)]
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// Bytes this user can still write on the disk holding `dir`; `None` when
/// the system will not say.
#[cfg(windows)]
pub fn free(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is a NUL-terminated wide string and `free` a u64 to
    // fill in, both alive for the call; the other two results are not asked for.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_follow_the_take_format() {
        // One stereo track at 48 kHz: 384 kB/s.
        let stereo = Budget::of(48_000, 2);
        assert_eq!(stereo.bytes_per_second, 384_000);
        assert_eq!(stereo.floor(), (256 << 20) + 60 * 384_000);
        assert_eq!(stereo.start_minimum(), (256 << 20) + 660 * 384_000);
        // Eight stereo tracks at 96 kHz need sixteen times the room per second.
        let big = Budget::of(96_000, 16);
        assert_eq!(big.bytes_per_second, 16 * stereo.bytes_per_second);
        assert!(big.start_minimum() > 4 << 30);
    }

    #[test]
    fn a_recording_is_refused_without_room_for_ten_minutes() {
        let b = Budget::of(48_000, 2);
        assert!(b.check_start(Some(b.start_minimum()), 1).is_ok());
        assert!(
            b.check_start(None, 1).is_ok(),
            "an unreadable disk does not refuse"
        );
        let e = b.check_start(Some(b.start_minimum() - 1), 1).unwrap_err();
        assert!(
            e.starts_with("not enough disk space to record: 498 MB free"),
            "{e}"
        );
        assert!(e.contains("this track") && e.contains("10 minutes"), "{e}");
        let e = Budget::of(48_000, 4)
            .check_start(Some(100 << 20), 2)
            .unwrap_err();
        assert!(
            e.contains("100 MB free") && e.contains("these 2 tracks"),
            "{e}"
        );
    }

    #[test]
    fn the_disk_holding_a_folder_reports_its_free_space() {
        let room = free(&std::env::temp_dir()).expect("the temp folder's disk answers");
        assert!(room > 0);
        assert_eq!(free(Path::new("/no/such/folder/anywhere")), None);
    }

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(size(212 << 20), "212 MB");
        assert_eq!(size(3 << 29), "1.5 GB");
    }
}
