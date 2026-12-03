//! Build info for the About window: `git describe` of the source tree
//! (BITDEPTH_GIT) and the target (BITDEPTH_TARGET). Git is only read.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    let describe =
        git(&["describe", "--always", "--dirty", "--tags"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=BITDEPTH_GIT={describe}");
    println!(
        "cargo:rustc-env=BITDEPTH_TARGET={}",
        std::env::var("TARGET").unwrap_or_default()
    );
    // Describe again when the checked-out commit, a tag or the index moves.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        for f in ["HEAD", "index", "packed-refs", "refs/tags"] {
            println!("cargo:rerun-if-changed={dir}/{f}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
