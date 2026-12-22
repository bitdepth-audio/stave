//! The Tilt example plugin (`examples/tilt`), installed as a VST3 and as
//! a CLAP the way each platform's hosts find them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Tilt's library, as cargo reports it: built (or found up to date) by
/// the cargo that built this test, which names the file in its JSON
/// messages. Where the build directory keeps a dependency's artifacts is
/// cargo's own business (1.100 moved them out of the test's folder).
///
/// It builds in a target directory of its own. Tilt alone resolves
/// `stave` with other features than the test run's packages together,
/// and cargo keeps features out of an rlib's file name, so a build in the
/// shared directory would overwrite the test run's `libstave` in place:
/// the doctests that `cargo test` runs next (stave-test's, which use
/// Tilt) would then fail to link Tilt against their `stave`.
///
/// The directory is `CARGO_TARGET_TMPDIR/tilt`, or `STAVE_TILT_TARGET_DIR`
/// when nextest's `build-tilt` setup script (scripts/build-tilt.sh) has
/// built Tilt there already, so this finds it up to date.
pub fn library() -> PathBuf {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(build).clone()
}

fn build() -> PathBuf {
    let out = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--locked",
            "--offline",
            "--lib",
            "-p",
            "stave-tilt-vst3",
        ])
        .arg("--target-dir")
        .arg(match std::env::var_os("STAVE_TILT_TARGET_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => Path::new(env!("CARGO_TARGET_TMPDIR")).join("tilt"),
        })
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cargo could not build stave-tilt-vst3"
    );
    let name = format!(
        "{}stave_tilt_vst3{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let lib = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .flat_map(|message| match message["filenames"].as_array() {
            Some(files) => files.clone(),
            None => Vec::new(),
        })
        .filter_map(|file| file.as_str().map(PathBuf::from))
        .find(|file| file.file_name().is_some_and(|f| f == name.as_str()))
        .expect("cargo named no Tilt library");
    assert!(lib.is_file(), "no plugin library at {}", lib.display());
    lib
}

/// Where [`install`] put each format's plugin (what a host opens).
pub struct Installed {
    pub vst3: PathBuf,
    pub clap: PathBuf,
}

/// Install Tilt as `StaveTilt` in the VST3 folder `vst3` and the CLAP
/// folder `clap`, laid out as this platform's hosts expect: bundles on
/// macOS; elsewhere a VST3 bundle with the library under its
/// architecture's folder, and the library itself as the `.clap`.
pub fn install(vst3: &Path, clap: &Path) -> Installed {
    let lib = library();
    let copy = |to: PathBuf| {
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(&lib, &to).unwrap();
    };
    let installed = Installed {
        vst3: vst3.join("StaveTilt.vst3"),
        clap: clap.join("StaveTilt.clap"),
    };
    if cfg!(target_os = "macos") {
        for (bundle, ext) in [(&installed.vst3, "vst3"), (&installed.clap, "clap")] {
            let contents = bundle.join("Contents");
            copy(contents.join("MacOS").join("StaveTilt"));
            std::fs::write(
                contents.join("Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>StaveTilt</string>
<key>CFBundleIdentifier</key><string>test.stave.tilt.{ext}</string>
<key>CFBundlePackageType</key><string>BNDL</string>
</dict></plist>"#
                ),
            )
            .unwrap();
        }
    } else {
        let (os, binary) = if cfg!(windows) {
            ("win", "StaveTilt.vst3")
        } else {
            ("linux", "StaveTilt.so")
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" if cfg!(windows) => "arm64",
            arch => arch,
        };
        copy(
            installed
                .vst3
                .join("Contents")
                .join(format!("{arch}-{os}"))
                .join(binary),
        );
        copy(installed.clap.clone());
    }
    installed
}

/// Install Tilt in a fresh scratch folder named after this process and
/// `name` (one per test: tests of one binary run side by side).
pub fn install_in_scratch(name: &str) -> Installed {
    let root = std::env::temp_dir().join(format!("tilt-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    install(&root.join("VST3"), &root.join("CLAP"))
}
