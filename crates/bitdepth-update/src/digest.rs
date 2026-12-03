//! File digests (SHA-256, through `shasum`).

use std::path::Path;

use crate::tool;

/// `path`'s SHA-256, lowercase hex.
pub fn sha256(path: &Path) -> Result<String, String> {
    let out = tool::text("/usr/bin/shasum", &[&"-a", &"256", &"-b", &path])?;
    let hex = out
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if hex.len() != 64 {
        return Err(format!("shasum printed no digest for {}", path.display()));
    }
    Ok(hex)
}

/// Whether `path` is `size` bytes with SHA-256 `expected`.
pub fn check(path: &Path, size: u64, expected: &str) -> Result<(), String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if len != size {
        return Err(format!(
            "the download is {len} bytes; the appcast says {size}"
        ));
    }
    let got = sha256(path)?;
    if got != expected {
        return Err(format!(
            "the download's SHA-256 is {got}; the appcast says {expected}"
        ));
    }
    Ok(())
}

// shasum is one of the tools macOS ships (`tool`).
#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn a_digest_matches_the_known_one_and_a_wrong_one_is_refused() {
        let path =
            std::env::temp_dir().join(format!("bitdepth-update-digest-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(super::sha256(&path).unwrap(), abc);
        assert!(super::check(&path, 3, abc).is_ok());
        assert!(super::check(&path, 4, abc).unwrap_err().contains("bytes"));
        assert!(super::check(&path, 3, &"0".repeat(64))
            .unwrap_err()
            .contains("SHA-256"));
        std::fs::remove_file(path).unwrap();
    }
}
