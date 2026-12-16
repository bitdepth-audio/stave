//! Build info for the About window: `git describe` of the commit checked
//! out (BITDEPTH_GIT) and the target (BITDEPTH_TARGET). The name is the
//! commit's: edits on top of it are not in it (telling would mean running
//! again whenever any file in the tree changes). Git is only read:
//! `--no-optional-locks` keeps it from rewriting anything this script
//! watches, which made every second cargo call rebuild the crate.
//!
//! For Windows (MSVC) the binary also gets its icon and version
//! information (`windows/resource.rs`).

use std::path::PathBuf;
use std::process::Command;

#[path = "windows/resource.rs"]
mod resource;

/// Link the icon and the version information into this package's binaries.
fn windows_resources() {
    let ico = "windows/bloom.ico";
    println!("cargo:rerun-if-changed={ico}");
    println!("cargo:rerun-if-changed=windows/resource.rs");
    let version = resource::Version {
        version: env!("CARGO_PKG_VERSION"),
        product: "Bloom",
        company: "Bitdepth Audio",
        file_name: "Bloom.exe",
    };
    let res = std::fs::read(ico)
        .map_err(|e| format!("{ico}: {e}"))
        .and_then(|ico| resource::compile(&ico, &version))
        .expect("the Windows resources compile");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"))
        .join("bloom.res");
    std::fs::write(&out, res).expect("OUT_DIR is writable");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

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

/// What `git describe` reads, as paths to watch: `HEAD` (a checkout, or
/// a commit with no branch), the branch it names, and the tags. In a
/// linked worktree `HEAD` is its own and the refs are the repository's
/// (the common directory).
fn watched() -> Vec<PathBuf> {
    let dir = |which: &str| git(&["rev-parse", "--path-format=absolute", which]).map(PathBuf::from);
    let (Some(own), Some(common)) = (dir("--absolute-git-dir"), dir("--git-common-dir")) else {
        return Vec::new();
    };
    let mut paths = vec![
        own.join("HEAD"),
        common.join("packed-refs"),
        common.join("refs/tags"),
    ];
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        // A commit writes the branch's own file. While the branch is only
        // in packed-refs that file is not there yet: the folder it will
        // appear in is watched instead.
        let mut branch = common.join(branch);
        while !branch.exists() && branch.pop() {}
        paths.push(branch);
    }
    paths
}

fn main() {
    let describe = git(&["describe", "--always", "--tags"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=BITDEPTH_GIT={describe}");
    println!(
        "cargo:rustc-env=BITDEPTH_TARGET={}",
        std::env::var("TARGET").unwrap_or_default()
    );
    // Only what exists: cargo takes a watched path that is missing (a
    // fresh clone has no packed-refs) as changed on every call.
    for path in watched().iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-changed=build.rs");
    let target = |key: &str| std::env::var(format!("CARGO_CFG_TARGET_{key}")).unwrap_or_default();
    if target("OS") == "windows" && target("ENV") == "msvc" {
        windows_resources();
    }
}
