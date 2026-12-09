//! Build info for the About window: `git describe` of the source tree
//! (BITDEPTH_GIT) and the target (BITDEPTH_TARGET). Git is only read:
//! `--no-optional-locks` keeps it from rewriting the index this script
//! watches, which made every second cargo call rebuild the crate.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    // `git status` honours the lock option; `git describe --dirty`
    // refreshes the index first.
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|changes| !changes.is_empty());
    let describe = git(&["describe", "--always", "--tags"]).unwrap_or_else(|| "unknown".into());
    println!(
        "cargo:rustc-env=BITDEPTH_GIT={describe}{}",
        if dirty { "-dirty" } else { "" }
    );
    println!(
        "cargo:rustc-env=BITDEPTH_TARGET={}",
        std::env::var("TARGET").unwrap_or_default()
    );
    // Describe again when the checked-out commit, a tag or the index moves.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        for f in ["HEAD", "index", "packed-refs", "refs/tags"] {
            // Only what exists: cargo takes a watched path that is missing
            // (a fresh clone has no packed-refs) as changed on every call.
            if std::path::Path::new(&dir).join(f).exists() {
                println!("cargo:rerun-if-changed={dir}/{f}");
            }
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
