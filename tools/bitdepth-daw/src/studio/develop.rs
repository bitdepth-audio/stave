//! Plugin development from the studio's side: which inserts are Bitdepth
//! plugins with a crate in the stave-plugins checkout, and the jobs run
//! for them — Rebuild & reload, Validate and Bench (see `crate::develop`).
//! A build that finishes is loaded at the next main-thread poll, in place
//! of every insert of its plugin (see reload.rs).

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

use super::{lock, Shared, Studio};
use crate::develop::checkout::Checkout;
use crate::develop::job::{Job, Kind};
use crate::develop::settings::DevelopSettings;
use crate::develop::{build, checks, install};

/// An insert, as the Develop window and the API list it.
#[derive(Clone, Debug, Serialize)]
pub struct DevInsert {
    pub uid: u32,
    pub track: u32,
    pub track_name: String,
    pub name: String,
    /// The plugin id (the installed bundle).
    pub plugin: String,
    /// The plugin crate that builds it, when the checkout has one.
    pub krate: Option<String>,
    /// Its reported latency, frames, while it is loaded.
    pub latency: Option<u32>,
    /// The development build it plays, when not the installed plugin.
    pub build: Option<PathBuf>,
}

/// The development settings.
pub fn develop_settings(st: &Shared) -> DevelopSettings {
    lock(st).prefs.develop.clone()
}

/// Change the development settings (saved with this Mac's preferences).
pub fn set_develop_settings(
    st: &Shared,
    f: impl FnOnce(&mut DevelopSettings),
) -> Result<(), String> {
    let mut s = lock(st);
    f(&mut s.prefs.develop);
    s.prefs.save()
}

/// Every insert in the session, with the crate that builds it if the
/// checkout has one (reads the checkout: not every frame).
pub fn develop_inserts(st: &Shared) -> Vec<DevInsert> {
    let (rows, checkout) = {
        let s = lock(st);
        let latency = |uid| s.rig.as_ref().and_then(|r| r.plugin_latency(uid));
        let rows: Vec<DevInsert> = s
            .session
            .tracks
            .iter()
            .flat_map(|t| t.inserts.iter().map(move |i| (t, i)))
            .map(|(t, i)| DevInsert {
                uid: i.uid,
                track: t.id,
                track_name: t.name.clone(),
                name: i.name.clone(),
                plugin: i.plugin.clone(),
                krate: None,
                latency: latency(i.uid),
                build: s.builds.get(&i.plugin).cloned(),
            })
            .collect();
        (rows, Checkout::new(s.prefs.develop.plugins_dir()))
    };
    let crates = checkout.crates();
    rows.into_iter()
        .map(|mut r| {
            r.krate = crates
                .iter()
                .find(|c| {
                    Some(c.bundle.as_str())
                        == std::path::Path::new(&r.plugin)
                            .file_stem()
                            .and_then(|s| s.to_str())
                })
                .map(|c| c.krate.clone());
            r
        })
        .collect()
}

/// Every job of this run, newest first.
pub fn develop_jobs(st: &Shared) -> Vec<Arc<Job>> {
    lock(st).develop.jobs()
}

pub fn develop_job(st: &Shared, id: u32) -> Option<Arc<Job>> {
    lock(st).develop.job(id)
}

impl Studio {
    /// Insert `uid`'s plugin id and a title for its jobs ("Contour on Bass").
    fn dev_target(&self, uid: u32) -> Result<(String, String), String> {
        let (t, i) = self
            .session
            .tracks
            .iter()
            .find_map(|t| t.inserts.iter().find(|i| i.uid == uid).map(|i| (t, i)))
            .ok_or("no such insert")?;
        Ok((i.plugin.clone(), format!("{} on {}", i.name, t.name)))
    }
}

/// Rebuild insert `uid`'s plugin from the checkout, install it, and load
/// it in place of every insert of that plugin when it is built.
pub fn develop_build(st: &Shared, uid: u32) -> Result<Arc<Job>, String> {
    let mut s = lock(st);
    let (plugin, title) = s.dev_target(uid)?;
    let settings = s.prefs.develop.clone();
    let checkout = Checkout::new(settings.plugins_dir());
    if !checkout.exists() {
        return Err(format!(
            "no plugins source at {}: choose the folder in Develop plugins",
            checkout.root.display()
        ));
    }
    let krate = checkout.crate_for(&plugin).ok_or_else(|| {
        format!(
            "the plugins source at {} does not build {plugin}",
            checkout.root.display()
        )
    })?;
    let framework = settings.framework_dir();
    let place = build::place(
        settings.builds,
        &checkout,
        build::host_configured(&framework),
    )?;
    let steps = build::steps(
        &checkout,
        &framework,
        &krate,
        &place,
        &install::support().join("Builds"),
    );
    s.develop
        .start(Kind::Build, format!("Build {title}"), Some(uid), steps)
}

/// Run `kind` (validate or bench) on the bundle insert `uid` plays.
pub fn develop_check(st: &Shared, uid: u32, kind: Kind) -> Result<Arc<Job>, String> {
    let mut s = lock(st);
    let (plugin, title) = s.dev_target(uid)?;
    let framework = s.prefs.develop.framework_dir();
    let cli = checks::stave_cli(&framework).ok_or_else(|| format!("the plugin checker is not built: Build tools in Develop plugins (cargo build --release -p stave-cli in {})", framework.display()))?;
    let bundle = s
        .builds
        .get(&plugin)
        .cloned()
        .unwrap_or_else(|| PathBuf::from(&plugin));
    if !bundle.is_dir() {
        return Err(format!(
            "{} is not a plugin bundle on this Mac (Audio Units cannot be checked here)",
            bundle.display()
        ));
    }
    let (rate, block) = s.rig.as_ref().map(|r| r.block()).unwrap_or((48_000.0, 256));
    let verb = if kind == Kind::Bench {
        "Bench"
    } else {
        "Validate"
    };
    s.develop.start(
        kind,
        format!("{verb} {title}"),
        Some(uid),
        checks::steps(kind, &cli, &bundle, rate, block),
    )
}

/// Build the `stave` command the checks run.
pub fn develop_build_tools(st: &Shared) -> Result<Arc<Job>, String> {
    let mut s = lock(st);
    let framework = s.prefs.develop.framework_dir();
    s.develop.start(
        Kind::Tools,
        "Build the plugin checker".into(),
        None,
        checks::build_cli(&framework),
    )
}

/// Reload insert `uid`'s plugin from its installed bundle (built
/// elsewhere, say with stave-plugins' scripts/install.sh) at the next
/// main-thread poll.
pub fn develop_reload(st: &Shared, uid: u32) -> Result<(), String> {
    let mut s = lock(st);
    s.dev_target(uid)?;
    s.reloads.push((uid, None));
    s.notify();
    Ok(())
}

impl Studio {
    /// Load finished builds and asked-for reloads (main thread only).
    pub(super) fn poll_develop(&mut self) {
        if self.plugins.get().is_none() {
            return;
        }
        let builds = self.develop.take_finished_builds();
        self.reloads
            .extend(builds.into_iter().map(|(uid, bundle)| (uid, Some(bundle))));
        for (uid, from) in std::mem::take(&mut self.reloads) {
            if let Err(e) = self.reload_plugin(uid, from) {
                self.notices.fail(
                    super::notice::Domain::Plugin,
                    format!("could not reload the plugin: {e}"),
                );
            }
        }
    }
}
