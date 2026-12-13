//! A plugin's parameters and presets as the API sees them: names, ids,
//! normalized values and the plugin's own display text. Plugin controls
//! answer only on the main thread, so a request asks for a reading and
//! the next main-thread poll takes it into a cache the request then
//! answers from — the API thread never calls into a plugin. Parameter
//! changes from the API queue the same way.

use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use super::{lock, Shared, Studio};

/// How long a request waits for the main thread to read the plugin.
const WAIT: Duration = Duration::from_secs(3);

/// One parameter, as read on the main thread.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ParamView {
    /// Its position in the plugin's list: what automation and `set` take.
    pub index: u32,
    /// The format's forever id (VST3 ParamID, CLAP id, AU parameter id).
    pub id: u32,
    pub name: String,
    /// The unit's label ("dB"); empty for a bare number.
    pub unit: String,
    /// Normalized, 0..=1.
    pub value: f64,
    /// The plugin's own text for the value ("-6.0 dB"), where it gives one.
    pub display: Option<String>,
    /// Discrete positions (0 = continuous).
    pub steps: u32,
    /// Output only (a meter): it cannot be set.
    pub read_only: bool,
    /// Whether an automation lane reaches it.
    pub automatable: bool,
}

/// A loaded plugin's parameters and factory presets.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PluginView {
    pub uid: u32,
    pub name: String,
    pub params: Vec<ParamView>,
    pub presets: Vec<String>,
    /// The preset its program parameter is on now, if it has presets.
    pub preset: Option<usize>,
}

type ViewWaiters = Vec<(u64, SyncSender<Result<Arc<PluginView>, String>>)>;

/// The cache and the work asked of the main thread.
#[derive(Default)]
pub(super) struct Views {
    /// The last reading of each plugin: the ticket it answers, and the
    /// view (or why there is none).
    read: HashMap<u32, (u64, Result<Arc<PluginView>, String>)>,
    /// Plugins to read at the next poll, with the newest ticket asked.
    wanted: HashMap<u32, u64>,
    /// One-shot waiters notified directly by `serve_plugin_views` (replaces polling).
    waiters: HashMap<u32, ViewWaiters>,
    /// Parameter changes asked for: (uid, index, normalized).
    pub(super) sets: Vec<(u32, u32, f64)>,
    ticket: u64,
}

impl Views {
    #[cfg(test)]
    fn ask(&mut self, uid: u32) -> u64 {
        self.ticket += 1;
        self.wanted.insert(uid, self.ticket);
        self.ticket
    }

    fn ask_channel(
        &mut self,
        uid: u32,
    ) -> std::sync::mpsc::Receiver<Result<Arc<PluginView>, String>> {
        self.ticket += 1;
        let ticket = self.ticket;
        self.wanted.insert(uid, ticket);
        let (tx, rx) = sync_channel(1);
        self.waiters.entry(uid).or_default().push((ticket, tx));
        rx
    }

    /// The reading of `uid` that answers `ticket`, once there is one.
    #[cfg(test)]
    fn answer(&self, uid: u32, ticket: u64) -> Option<Result<Arc<PluginView>, String>> {
        self.read
            .get(&uid)
            .filter(|(t, _)| *t >= ticket)
            .map(|(_, r)| r.clone())
    }
}

/// Read `control` (main thread).
pub(crate) fn read(uid: u32, control: &mut bitdepth_plugins::InsertControl) -> PluginView {
    let infos = control.params().to_vec();
    let mut params = Vec::with_capacity(infos.len());
    let mut preset = None;
    let presets = control.presets().to_vec();
    for (i, p) in infos.iter().enumerate() {
        let index = i as u32;
        let value = control.value(index).unwrap_or(0.0);
        if p.program && !presets.is_empty() {
            preset = Some(
                ((value * f64::from(p.step_count.saturating_sub(1).max(1))).round() as usize)
                    .min(presets.len() - 1),
            );
        }
        let display = control.display(index, value).filter(|d| !d.is_empty());
        params.push(ParamView {
            index,
            id: p.id.0,
            name: p.name.clone(),
            unit: p.unit.clone(),
            value,
            display,
            steps: p.step_count,
            read_only: p.read_only,
            automatable: i < crate::plugins::AUTOMATABLE,
        });
    }
    PluginView {
        uid,
        name: control.name().to_string(),
        params,
        presets,
        preset,
    }
}

impl Studio {
    pub(super) fn has_insert(&self, uid: u32) -> bool {
        self.session
            .tracks
            .iter()
            .any(|t| t.inserts.iter().any(|i| i.uid == uid))
    }

    /// Apply the parameter changes asked for and take the readings asked
    /// for, if this is the main thread.
    pub(super) fn serve_plugin_views(&mut self) {
        if self.views.sets.is_empty() && self.views.wanted.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else {
            return;
        };
        let sets = std::mem::take(&mut self.views.sets);
        let mut problems = Vec::new();
        for &(uid, index, value) in &sets {
            match host.loaded.get_mut(&uid) {
                Some(p) => {
                    if !p.control.set_value(index, value) {
                        problems.push(format!(
                            "{} has no settable parameter {index}",
                            p.control.name()
                        ));
                    }
                }
                None => problems.push(format!("plugin {uid} is not loaded")),
            }
        }
        for (uid, ticket) in std::mem::take(&mut self.views.wanted) {
            let r = match host.loaded.get_mut(&uid) {
                Some(p) => Ok(Arc::new(read(uid, &mut p.control))),
                None => Err(format!(
                    "plugin {uid} is not loaded (not installed, or it failed to open)"
                )),
            };
            self.views.read.insert(uid, (ticket, r.clone()));
            if let Some(waiters) = self.views.waiters.get_mut(&uid) {
                let mut keep = Vec::new();
                for (t, tx) in waiters.drain(..) {
                    if t <= ticket {
                        let _ = tx.try_send(r.clone());
                    } else {
                        keep.push((t, tx));
                    }
                }
                *waiters = keep;
                if waiters.is_empty() {
                    self.views.waiters.remove(&uid);
                }
            }
        }
        if let Some(e) = problems.pop() {
            self.notices.fail(super::notice::Domain::Plugin, e);
        }
        if !sets.is_empty() {
            self.save();
        }
        // Readings of plugins gone from the session go with them.
        let keep: Vec<u32> = self
            .views
            .read
            .keys()
            .copied()
            .filter(|u| self.has_insert(*u))
            .collect();
        self.views.read.retain(|u, _| keep.contains(u));
    }
}

/// Insert `uid`'s parameters and presets, read on the main thread for
/// this request (waits for its next poll, at most a few seconds).
pub fn plugin_view(st: &Shared, uid: u32) -> Result<Arc<PluginView>, String> {
    let rx = {
        let mut s = lock(st);
        if !s.has_insert(uid) {
            return Err(format!("no plugin {uid}"));
        }
        let rx = s.views.ask_channel(uid);
        s.notify();
        // On the main thread (a test, or the window), answer at once.
        s.serve_plugin_views();
        rx
    };
    match rx.recv_timeout(WAIT) {
        Ok(r) => r,
        Err(_) => Err("Bloom's main thread did not read the plugin in time".into()),
    }
}

/// Set insert `uid`'s parameter `index` to `normalized` (0..=1), on the
/// main thread at its next poll; the project keeps it in the plugin's state.
pub fn set_plugin_param(st: &Shared, uid: u32, index: u32, normalized: f64) -> Result<(), String> {
    if !normalized.is_finite() {
        return Err("value needs a number 0..1".into());
    }
    let mut s = lock(st);
    if !s.has_insert(uid) {
        return Err(format!("no plugin {uid}"));
    }
    s.views.sets.push((uid, index, normalized.clamp(0.0, 1.0)));
    s.serve_plugin_views();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_answered_only_by_a_reading_taken_after_it() {
        let mut v = Views::default();
        let first = v.ask(4);
        v.read.insert(4, (first, Err("x".into())));
        let second = v.ask(4);
        assert!(v.answer(4, first).is_some());
        assert!(
            v.answer(4, second).is_none(),
            "a stale reading does not answer a newer request"
        );
        assert_eq!(v.wanted.get(&4), Some(&second));
    }

    #[test]
    fn unknown_plugins_and_bad_values_are_refused_without_waiting() {
        let st: Shared = Arc::new(std::sync::Mutex::new(Studio::empty(std::env::temp_dir())));
        assert_eq!(plugin_view(&st, 9).unwrap_err(), "no plugin 9");
        assert!(set_plugin_param(&st, 9, 0, 0.5)
            .unwrap_err()
            .contains("no plugin 9"));
        assert!(set_plugin_param(&st, 9, 0, f64::NAN).is_err());
    }

    /// Apple's DLSMusicDevice (on every Mac): names, values and display
    /// text read, and a value set.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_plugin_reads_its_parameters_and_takes_a_value() {
        let Some(c) = stave_host::au::components()
            .into_iter()
            .find(|c| c.name == "DLSMusicDevice")
        else {
            return;
        };
        let info = bitdepth_plugins::PluginInfo {
            id: bitdepth_plugins::PluginId::AudioUnit(c.codes),
            name: c.name,
            vendor: c.manufacturer,
            format: bitdepth_plugins::Format::AudioUnit,
            kind: bitdepth_plugins::Kind::Instrument,
        };
        let Ok((_processor, mut control)) = bitdepth_plugins::Insert::open(&info, 48_000.0, 256)
        else {
            return;
        };
        let v = read(3, &mut control);
        assert_eq!(v.uid, 3);
        assert!(!v.params.is_empty(), "DLS has parameters");
        assert!(v
            .params
            .iter()
            .all(|p| !p.name.is_empty() && (0.0..=1.0).contains(&p.value)));
        assert!(v
            .params
            .iter()
            .enumerate()
            .all(|(i, p)| p.index as usize == i));
        // Display text follows the value asked about (the processor applies
        // a set at its next block, so reading back is the e2e's to check).
        let Some(p) = v
            .params
            .iter()
            .find(|p| !p.read_only && p.steps == 0 && p.display.is_some())
        else {
            return;
        };
        assert_ne!(
            control.display(p.index, 0.0),
            control.display(p.index, 1.0),
            "{} shows its value",
            p.name
        );
        assert!(
            control.set_value(p.index, 0.25),
            "a settable parameter takes a value"
        );
    }
}
