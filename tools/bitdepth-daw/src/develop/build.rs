//! Building a plugin: the steps a Rebuild & reload runs.
//!
//! The commands are stave-plugins' own: `cargo build --release -p CRATE`,
//! then `make_bundle` from `scripts/lib/bundle-common.sh` (the bundle,
//! its moduleinfo.json and ad-hoc signature, exactly as
//! `scripts/install.sh` makes them). Validation is its own job (see
//! checks.rs) so the edit-and-listen loop stays short.
//!
//! On the build host the pair runs through the framework's
//! `scripts/offload.sh macos`, which syncs the checkout, runs under
//! `nice` in one of the host's build slots, and fetches the bundle back
//! (`STAVE_OFFLOAD_FETCH`). On this Mac it runs under `nice -n 10`. With
//! Auto, a build host that cannot be reached (offload's status 255) falls
//! back to this Mac. Either way the bundle is then installed and copied
//! for loading (see install.rs), and the job's result names both.

use std::path::{Path, PathBuf};

use super::checkout::{Checkout, PluginCrate};
use super::install;
use super::job::{Job, Run, Step};
use super::settings::Builds;

/// Where a build will run.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// The build host; `fallback`: this Mac if it cannot be reached.
    Host { fallback: bool },
    /// This Mac; with the reason when the build host was wanted.
    Local(Option<String>),
}

/// Where `builds` sends a build of `checkout`. `host_configured`: the
/// framework's configuration names a macOS build host.
pub fn place(builds: Builds, checkout: &Checkout, host_configured: bool) -> Result<Place, String> {
    let blocked = checkout.linked().or_else(|| {
        (!host_configured).then(|| {
            "no macOS build host is configured (STAVE_MACOS_HOST in ~/.config/stave/env)"
                .to_string()
        })
    });
    match (builds, blocked) {
        (Builds::Local, _) => Ok(Place::Local(None)),
        (Builds::Auto, None) => Ok(Place::Host { fallback: true }),
        (Builds::Host, None) => Ok(Place::Host { fallback: false }),
        (Builds::Auto, Some(why)) => Ok(Place::Local(Some(why))),
        (Builds::Host, Some(why)) => Err(format!("cannot build on the build host: {why}")),
    }
}

/// Whether the framework's configuration names a macOS build host (the
/// key `scripts/lib/config.sh` reads, from the same files).
pub fn host_configured(framework: &Path) -> bool {
    if std::env::var("STAVE_MACOS_HOST").is_ok_and(|v| !v.is_empty()) {
        return true;
    }
    let home = crate::projects::home();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    [config.join("stave/env"), framework.join(".stave/local.env")]
        .iter()
        .any(|f| {
            std::fs::read_to_string(f).is_ok_and(|t| {
                t.lines().any(|l| {
                    l.trim()
                        .strip_prefix("STAVE_MACOS_HOST=")
                        .is_some_and(|v| !v.trim().trim_matches('"').is_empty())
                })
            })
        })
}

/// The shell line that builds and bundles crate `$1` into folder `out`
/// (stave-plugins' scripts).
fn build_and_bundle(out: &str) -> String {
    format!("cargo build --release --color never -p \"$1\" && source scripts/lib/bundle-common.sh && make_bundle \"$1\" release {out} vst3")
}

/// The build on the build host: the bundle comes back to `build/` in the checkout.
fn on_host(checkout: &Checkout, framework: &Path, c: &PluginCrate) -> Run {
    let offload = framework.join("scripts/offload.sh").display().to_string();
    let line = build_and_bundle("build");
    let mut run = Run::new(
        &offload,
        &["macos", "--", "bash", "-c", &line, "bloom", &c.krate],
        checkout.root.clone(),
    );
    run.env.push((
        "STAVE_OFFLOAD_FETCH".into(),
        format!("build/{}.vst3", c.bundle),
    ));
    run.env.push((
        "STAVE_OFFLOAD_NAME".into(),
        format!("bloom-develop-{}", c.krate),
    ));
    run
}

/// The build on this Mac, niced, into `out`.
fn on_this_mac(checkout: &Checkout, c: &PluginCrate, out: &Path) -> Run {
    let line = build_and_bundle("\"$2\"");
    Run::new(
        "nice",
        &[
            "-n",
            "10",
            "bash",
            "-c",
            &line,
            "bloom",
            &c.krate,
            &out.display().to_string(),
        ],
        checkout.root.clone(),
    )
}

/// The steps that build `c` at `place`, install it and copy it for
/// loading; the job's result is `{installed, loaded, place}`.
pub fn steps(
    checkout: &Checkout,
    framework: &Path,
    c: &PluginCrate,
    place: &Place,
    builds_dir: &Path,
) -> Vec<Step> {
    let bundle = format!("{}.vst3", c.bundle);
    let (host_built, local_built) = (
        checkout.root.join("build").join(&bundle),
        builds_dir.join(&bundle),
    );
    let (host, local) = (
        on_host(checkout, framework, c),
        on_this_mac(checkout, c, builds_dir),
    );
    let place = place.clone();
    let build: Step = Step::Do(Box::new(move |j: &Job| {
        // A bundle left from an earlier build must not pass for this one.
        let _ = std::fs::remove_dir_all(&host_built);
        let _ = std::fs::remove_dir_all(&local_built);
        let (built, place) = match place {
            Place::Host { fallback } => match j.command(&host) {
                Ok(()) => (host_built, "build host"),
                Err(e) if fallback && e.ends_with("status 255") => {
                    j.log("the build host could not be reached: building on this Mac".into());
                    j.command(&local)?;
                    (local_built, "this Mac")
                }
                Err(e) => return Err(e),
            },
            Place::Local(why) => {
                if let Some(why) = why {
                    j.log(format!("building on this Mac: {why}"));
                }
                j.command(&local)?;
                (local_built, "this Mac")
            }
        };
        if !built.is_dir() {
            return Err(format!("the build made no bundle at {}", built.display()));
        }
        let done = install::install(
            &built,
            &install::vst3_dir(),
            &install::support().join("Loaded"),
        )?;
        j.log(format!("installed {}", done.installed.display()));
        j.set_result(serde_json::json!({ "installed": done.installed, "loaded": done.loaded, "place": place }));
        Ok(())
    }));
    vec![build]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(linked: bool) -> (Checkout, PathBuf) {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("bloom-build-{}-{n}-{linked}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let patch = if linked {
            "[patch.\"https://github.com/bitdepth-audio/stave\"]\nstave = { path = \"/x/stave/crates/stave\" }\n"
        } else {
            ""
        };
        std::fs::write(root.join("Cargo.toml"), format!("[workspace]\n{patch}")).unwrap();
        (Checkout::new(root.clone()), root)
    }

    #[test]
    fn auto_builds_on_the_host_unless_the_checkout_is_linked() {
        let (pinned, a) = checkout(false);
        let (linked, b) = checkout(true);
        assert_eq!(
            place(Builds::Auto, &pinned, true),
            Ok(Place::Host { fallback: true })
        );
        assert!(
            matches!(place(Builds::Auto, &linked, true), Ok(Place::Local(Some(why))) if why.contains("/x/stave/crates/stave"))
        );
        assert!(matches!(
            place(Builds::Auto, &pinned, false),
            Ok(Place::Local(Some(_)))
        ));
        assert!(place(Builds::Host, &linked, true).is_err());
        assert_eq!(
            place(Builds::Host, &pinned, true),
            Ok(Place::Host { fallback: false })
        );
        assert_eq!(place(Builds::Local, &pinned, true), Ok(Place::Local(None)));
        let _ = (std::fs::remove_dir_all(a), std::fs::remove_dir_all(b));
    }

    #[test]
    fn builds_run_the_checkouts_own_build_and_bundle_scripts() {
        let (c, root) = checkout(false);
        let krate = PluginCrate {
            krate: "stave-contour-vst3".into(),
            dir: root.join("plugins/contour"),
            bundle: "BitdepthContour".into(),
        };
        let run = on_host(&c, Path::new("/s"), &krate);
        // A path, so compared as one: Windows joins with `\`.
        assert_eq!(Path::new(&run.program), Path::new("/s/scripts/offload.sh"));
        assert_eq!(run.args[..3], ["macos", "--", "bash"]);
        assert!(run.args[4].contains("make_bundle \"$1\" release build vst3"));
        assert_eq!(run.args[6], "stave-contour-vst3");
        assert!(run.env.contains(&(
            "STAVE_OFFLOAD_FETCH".into(),
            "build/BitdepthContour.vst3".into()
        )));
        let run = on_this_mac(&c, &krate, Path::new("/out"));
        assert_eq!(
            (run.program.as_str(), &run.args[..2]),
            ("nice", &["-n".to_string(), "10".to_string()][..])
        );
        assert_eq!(run.args.last().map(String::as_str), Some("/out"));
        let _ = std::fs::remove_dir_all(root);
    }
}
