//! Downloads, through curl (the system's TLS and proxy settings).
//! Only HTTPS is fetched, except from this Mac itself (tests and a local
//! appcast while preparing a release).

use std::path::Path;

use crate::tool;

/// Whether `url` may be fetched.
pub fn allowed(url: &str) -> Result<(), String> {
    if url.starts_with("https://") {
        return Ok(());
    }
    let local = [
        "http://127.0.0.1:",
        "http://127.0.0.1/",
        "http://localhost:",
        "http://localhost/",
    ];
    if local.iter().any(|p| url.starts_with(p)) {
        return Ok(());
    }
    Err(format!("{url}: updates are fetched over HTTPS only"))
}

/// The arguments every fetch shares: fail on HTTP errors, follow redirects
/// only to HTTPS, and give up on a connection that stalls for 30 seconds
/// (a slow but moving download is never cut off).
const COMMON: [&str; 13] = [
    "--fail",
    "--silent",
    "--show-error",
    "--location",
    "--proto-redir",
    "=https",
    "--connect-timeout",
    "20",
    "--speed-limit",
    "1",
    "--speed-time",
    "30",
    "--globoff",
];

pub fn bytes(url: &str) -> Result<Vec<u8>, String> {
    allowed(url)?;
    let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = COMMON
        .iter()
        .map(|a| a as &dyn AsRef<std::ffi::OsStr>)
        .collect();
    args.push(&url);
    tool::run("/usr/bin/curl", &args)
}

/// Download `url` to `dest` (written as `dest.part`, renamed when whole).
pub fn file(url: &str, dest: &Path) -> Result<(), String> {
    allowed(url)?;
    let part = dest.with_extension("part");
    let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = COMMON
        .iter()
        .map(|a| a as &dyn AsRef<std::ffi::OsStr>)
        .collect();
    args.extend([&"--output" as &dyn AsRef<std::ffi::OsStr>, &part, &url]);
    let got = tool::run("/usr/bin/curl", &args);
    if let Err(e) = got {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, dest)
        .map_err(|e| format!("could not keep the download {}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_https_or_this_mac_is_fetched() {
        assert!(super::allowed("https://example.invalid/appcast.json").is_ok());
        assert!(super::allowed("http://127.0.0.1:8080/appcast.json").is_ok());
        assert!(super::allowed("http://localhost/appcast.json").is_ok());
        assert!(super::allowed("http://example.invalid/appcast.json").is_err());
        assert!(super::allowed("http://localhost.example.invalid/a").is_err());
        assert!(super::allowed("file:///etc/passwd").is_err());
    }
}
