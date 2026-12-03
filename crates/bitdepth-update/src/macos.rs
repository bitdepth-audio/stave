//! This Mac's macOS version (`kern.osproductversion`, read without
//! starting a process, so a panic hook may call it).

/// For example `14.6.1`; empty if the kernel will not say.
#[cfg(target_os = "macos")]
pub fn version() -> String {
    let name = c"kern.osproductversion";
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: `buf` is writable for `len` bytes, `len` is updated to what
    // was written, and no new value is passed in.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return String::new();
    }
    let text = &buf[..len.min(buf.len())];
    String::from_utf8_lossy(text)
        .trim_end_matches('\0')
        .to_string()
}

/// Not a Mac: there is no macOS version to report.
#[cfg(not(target_os = "macos"))]
pub fn version() -> String {
    String::new()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn this_mac_reports_a_version_that_parses() {
        let v = super::version();
        assert!(v.parse::<crate::Version>().is_ok(), "{v:?}");
    }
}
