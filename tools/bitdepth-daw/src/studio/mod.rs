//! The studio: the session being edited plus the rig playing it. The
//! window (`app.rs`) and the local API (`api.rs`) both call these
//! functions; every edit reaches the engine at once — fader moves as
//! sample-accurate events, routing changes as a graph rebuild that keeps
//! running processors — and is journalled until the project is saved
//! (see `project.rs`).

mod activity;
mod amp;
mod automation;
mod capture;
mod chat;
mod clips;
mod crossfade;
mod develop;
mod device_state;
#[cfg(test)]
mod device_state_test;
#[cfg(test)]
mod edits_test;
#[cfg(test)]
pub(crate) mod effects_test;
#[cfg(test)]
mod engine_trouble_test;
mod export;
mod groups;
mod history;
mod inserts;
mod io;
mod live_midi;
mod midi;
mod midi_devices;
pub mod notice;
pub mod perf;
mod plugin_view;
mod project;
mod reload;
#[cfg(test)]
mod reload_test;
mod routing;
mod scenes;
pub mod script;
#[cfg(all(test, target_os = "macos", feature = "sd3-native-tests"))]
pub(crate) mod sd3_test;
#[cfg(test)]
mod sends_test;
mod takes;
#[cfg(test)]
mod takes_test;
#[cfg(test)]
mod tempo_cost;
mod track_presets;
#[cfg(test)]
mod track_presets_test;
mod train;

pub use activity::{Activity, ActivityConflict, ActivityEffect, ActivityEvent, ActivityMachine};
pub use amp::{has_replica, model_folders, model_listing, play_amp, set_model_folders, AmpTarget};
pub use automation::*;
pub use capture::{cancel_capture, capture_state, start_capture, CaptureKind, CaptureState};
pub use chat::{ask_chat, chat_prefs, set_chat_prefs, set_chat_running, take_chat_message};
pub use clips::*;
pub use crossfade::crossfade;
pub use develop::*;
use device_state::{DeviceEffect, DeviceEvent, DeviceMachine};
pub use device_state::{DeviceFailure, DeviceState};
pub use export::{bounce, cancel_render, export, export_midi, freeze, freeze_many, job, FROZEN};
pub use groups::{
    group_tracks, select_range, select_toggle, select_tracks, set_folded, ungroup_tracks,
};
pub use history::{key as gesture, redo, undo};
pub use inserts::*;
pub use io::*;
pub use live_midi::{knobs, midi_in, set_knob, set_knob_ranged, MidiIn, Msg};
pub use midi::*;
pub use midi_devices::{midi_mpe, set_midi_device, set_midi_input, set_midi_sources, MidiSource};
use notice::{Domain, Level};
pub use plugin_view::{plugin_view, set_plugin_param, PluginView};
pub use project::{
    close, collect_as, export_dawproject, export_dawproject_to, import, import_dawproject,
    import_rate, library, request, set_library, set_preview_level, CollectReport, Op,
};
pub use routing::{
    restore_stereo_output, set_hardware_input, set_plugin_input, setup_drum_outputs,
};
pub use scenes::{recall_scene, store_scene};
use stave_machine::Machine;
pub use takes::dismiss_take_notice;
pub use track_presets::{add_track_preset, track_presets, TrackPreset, TRACK_PRESETS};
pub use train::{start_training, TrainState, Training};

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::device::DeviceStatus;
use std::collections::HashMap;

use crate::graph::{self, Solo};
use crate::media::{self, Library};
use crate::plugins::{MainThread, PluginHost};
use crate::prefs::{IoSetup, Prefs};
use crate::rig::Rig;
use crate::session::{gain, Kind, Session, Track, Tracks, Transport};

#[derive(Clone, Copy, Default)]
pub(super) struct DirtyFlags(u8);

impl DirtyFlags {
    pub(super) const WAKE: u8 = 1 << 0;
    pub(super) const FADERS: u8 = 1 << 1;
    pub(super) const LANES: u8 = 1 << 2;
    pub(super) const PLUGINS: u8 = 1 << 3;

    pub(super) fn mark(&mut self, flag: u8) {
        self.0 |= flag;
    }
    pub(super) fn clear(&mut self, flag: u8) {
        self.0 &= !flag;
    }
    pub(super) fn has(&self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }
    pub(super) fn take(&mut self, flag: u8) -> bool {
        let was = self.has(flag);
        self.clear(flag);
        was
    }
}

pub struct Studio {
    dir: PathBuf,
    /// What is being edited: everything a project file holds.
    session: Session,
    /// Monotonic counter incremented on every session edit or project swap.
    revision: u64,
    /// The audio files the clips play (and pitched clips' renders).
    media: Arc<Library>,
    /// Renders pitched clips' audio off the audio and main threads.
    pitch: media::pitch::Renderer,
    history: history::History,
    /// The GUI event-loop wake is dispatched after the current edit unlocks.
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    dirty: DirtyFlags,
    /// Cached until an edit, undo or project load changes the arrangement.
    overridden: Option<(Tracks, bool)>,
    selected: Option<u32>,
    /// The multi-selection (⇧/⌘-click); it counts only while it holds
    /// `selected`, so anything that refocuses a single track ends it.
    selected_tracks: Vec<u32>,
    strip_view: Option<crate::channel_strip::ChannelTarget>,
    activity: Activity,
    rec_tracks: Vec<u32>,
    /// Automation arm: control moves while playing write automation.
    auto_arm: bool,
    /// Parameters being written right now (Touch recording).
    touches: Vec<automation::Touch>,
    /// This Mac's settings: the device and each device's ports.
    prefs: Prefs,
    /// The installed plugins, Bitdepth's first.
    catalog: Arc<Vec<bitdepth_plugins::PluginInfo>>,
    /// The loaded inserts (main thread only).
    plugins: MainThread<PluginHost>,
    /// Presets asked for off the main thread: (insert uid, preset).
    presets: Vec<(u32, usize)>,
    /// Plugin state chunks asked for off the main thread (a model for a
    /// Replica, see amp.rs): (insert uid, chunk).
    plugin_states: Vec<(u32, Vec<u8>)>,
    /// Presets asked for by name (a track preset's chain, see
    /// track_presets.rs), applied once their plugin is open.
    named_presets: Vec<track_presets::Named>,
    /// Plugin readings and parameter changes for the API (main thread work).
    views: plugin_view::Views,
    /// Controller notes being recorded.
    midi_take: Option<live_midi::MidiTake>,
    /// A hardware capture in progress, and the last one's outcome.
    capture: Option<capture::Run>,
    capture_state: CaptureState,
    /// The last connection scan's findings.
    scan: Option<ScanSummary>,
    rig: Option<Rig>,
    /// Whether the device is opening, open or failed (`rig` is also
    /// away while a render has it, the device still open).
    device: DeviceState,
    /// The last render (export, bounce or freeze), running or finished.
    job: Option<Arc<crate::export::Job>>,
    /// What the user is told, one notice per domain (see notice.rs).
    notices: notice::Notices,
    /// Unsaved changes, the recovery journal, project work for the main thread.
    project: project::Project,
    /// Why launching could not open what it meant to (an unreadable
    /// project or settings file), shown once the device is open.
    launch_problem: Option<String>,
    /// Plugin development: builds, checks, and the builds loaded in place
    /// of installed plugins (by plugin id).
    develop: crate::develop::desk::Desk,
    builds: HashMap<String, PathBuf>,
    /// Inserts to reload at the next main-thread poll, each from a bundle
    /// (a development build) or from its installed plugin.
    reloads: Vec<(u32, Option<PathBuf>)>,
    /// Per-note expression each insert's plugin could not be sent, by
    /// uid (from the last poll; see [`PluginHost::uncarried`]).
    uncarried: HashMap<u32, u64>,
    /// The ARA documents as of the last main-thread poll, as JSON (the
    /// API reads it from its own thread).
    ara_status: String,
    /// A message for the chat window from the API (see chat/inbox.rs).
    chat_inbox: crate::chat::inbox::Inbox,
    /// The connected MIDI sources, from the delivery thread.
    midi_sources: Vec<MidiSource>,
    /// Live notes' ids (a controller's own, mapped to the DAW's).
    live_ids: live_midi::LiveIds,
    /// What the edits since the last [`test_trace`] did.
    #[cfg(test)]
    trace: Trace,
}

/// What edits did besides changing the session: the undo steps they
/// recorded (`~` for one that joined the step before it), how often the
/// session was marked unsaved, and what the engine was told, in order.
#[cfg(test)]
#[derive(Default)]
struct Trace {
    steps: Vec<&'static str>,
    saves: usize,
    engine: Vec<&'static str>,
}

/// The trace since the last call, as `steps|saves|engine` (see [`Trace`]).
#[cfg(test)]
pub fn test_trace(st: &Shared) -> String {
    let t = std::mem::take(&mut lock(st).trace);
    format!("{}|{}|{}", t.steps.join("+"), t.saves, t.engine.join(","))
}

impl Studio {
    /// Note an undo step for the tests of what edits do (nothing outside them).
    fn trace_step(&mut self, _label: &'static str) {
        #[cfg(test)]
        self.trace.steps.push(_label);
    }

    /// Note something told to the engine, likewise.
    fn trace_engine(&mut self, _what: &'static str) {
        #[cfg(test)]
        self.trace.engine.push(_what);
    }
}

pub type Shared = Arc<Mutex<Studio>>;

/// Lock the studio. A panic on another thread while it held the lock (an
/// API request, a render) must not take the window and every later
/// request down with it, so a poisoned lock is taken as it stands: the
/// session is still the user's work, and the journal can still save it.
pub fn lock(st: &Shared) -> StudioGuard<'_> {
    StudioGuard(Some(
        st.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
    ))
}

/// Coalesce changes within one operation and never call GUI code under the
/// studio mutex. The audio callback owns its own engine and uses no StudioGuard.
pub struct StudioGuard<'a>(Option<std::sync::MutexGuard<'a, Studio>>);

impl std::ops::Deref for StudioGuard<'_> {
    type Target = Studio;
    fn deref(&self) -> &Studio {
        self.0.as_deref().unwrap()
    }
}

impl std::ops::DerefMut for StudioGuard<'_> {
    fn deref_mut(&mut self) -> &mut Studio {
        self.0.as_deref_mut().unwrap()
    }
}

impl Drop for StudioGuard<'_> {
    fn drop(&mut self) {
        let mut studio = self.0.take().unwrap();
        if studio.dirty.take(DirtyFlags::WAKE) {
            let wake = studio.on_change.clone();
            drop(studio);
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}

/// Register the native window's wake callback. API-only studios need no hook.
pub fn on_change(st: &Shared, wake: impl Fn() + Send + Sync + 'static) {
    let mut s = lock(st);
    s.on_change = Some(Arc::new(wake));
    s.dirty.clear(DirtyFlags::WAKE);
}

/// What the window draws each frame.
pub struct Snapshot {
    pub activity: Activity,
    pub position: f64,
    pub device: DeviceStatus,
    pub device_state: DeviceState,
    pub overloads: u64,
    pub folder: String,
    pub tracks: Tracks,
    pub transport: Transport,
    pub main_db: f32,
    pub main_strip: crate::channel_strip::Master,
    /// Controller knobs mapped to plugin parameters and faders.
    pub knobs: Vec<crate::session::Knob>,
    pub strip_view: Option<crate::channel_strip::ChannelTarget>,
    pub selected: Option<u32>,
    /// Every selected track, in track order (the focused one among them).
    pub selected_tracks: Vec<u32>,
    pub rec_tracks: Vec<u32>,
    pub auto_arm: bool,
    /// The playhead in beats (where automated controls read their value).
    pub beat: f64,
    /// Some automation is overridden by a manual change (Re-Enable lights).
    pub overridden: bool,
    /// The clips' audio files (shared, for waveforms).
    pub media: Arc<Library>,
    /// What undo and redo would do.
    pub can_undo: Option<&'static str>,
    pub can_redo: Option<&'static str>,
    /// The running device's ports.
    pub io: IoSetup,
    pub scan: Option<ScanSummary>,
    /// The most severe problem (a warning or a failure; never a status).
    pub error: Option<String>,
    /// What is in progress, not a problem ("waiting for the audio device").
    pub status: Option<String>,
    /// Every domain's notice (the API lists them).
    pub notices: Vec<notice::Notice>,
    /// The recording's notice (why a take stopped on its own, that one was
    /// recovered after a crash, or that samples were lost): it stands, in
    /// a banner, until dismissed or the next recording (see `takes.rs`).
    pub take_notice: Option<String>,
    /// Loaded plugins' parameter names and presets (main thread only).
    pub plugins: Arc<crate::plugins::AllLabels>,
    /// Plugins safe mode keeps unloaded (they crashed the app loading).
    pub blocked: Vec<String>,
    /// Each loaded insert's reported latency, frames, by uid.
    pub latency: HashMap<u32, u32>,
    /// Per-note expression an insert's plugin could not be sent (it
    /// takes no per-note input and no MIDI), by uid: shown on the insert.
    pub uncarried: HashMap<u32, u64>,
    /// The connected MIDI sources and their settings.
    pub midi_sources: Vec<MidiSource>,
    pub midi_prefs: crate::midi_prefs::Midi,
    /// Changed since the project was last saved.
    pub dirty: bool,
    /// A crashed run left unsaved work to recover.
    pub recovery: bool,
    /// Projects opened, newest first (Open Recent).
    pub recent: Vec<PathBuf>,
}

/// Peaks since the last read (linear): per track, Main and the input.
pub struct Meters {
    pub tracks: Vec<(u32, f32)>,
    pub main: f32,
    pub input: f32,
}

impl Studio {
    fn automation_overridden(&mut self) -> bool {
        if let Some((tracks, value)) = &self.overridden {
            if tracks.same_version(&self.session.tracks) {
                return *value;
            }
        }
        let value = self.session.tracks.iter().any(|t| {
            t.automation
                .iter()
                .any(|e| !e.enabled && !e.points.is_empty())
        });
        self.overridden = Some((self.session.tracks.clone(), value));
        value
    }

    pub fn tracks(&self) -> &[Track] {
        &self.session.tracks
    }

    /// Whether `event` would be accepted now (pure; nothing changes).
    pub(super) fn check(&self, event: ActivityEvent) -> Result<(), ActivityConflict> {
        <ActivityMachine as Machine>::step(&self.activity, &event).map(|_| ())
    }

    /// The one place the activity changes: the machine decides, its
    /// effects run here (stop playback first, release a capture's probe),
    /// then the new activity is kept.
    pub(super) fn apply(&mut self, event: ActivityEvent) -> Result<(), ActivityConflict> {
        let step = <ActivityMachine as Machine>::step(&self.activity, &event)?;
        for effect in &step.effects {
            match effect {
                ActivityEffect::Halt => self.halt(),
                ActivityEffect::ReleaseProbe => self.release_probe(),
            }
        }
        self.activity = step.next;
        self.notify();
        Ok(())
    }

    /// Apply an event the caller has already checked; a refusal (a bug)
    /// is reported, not panicked on.
    pub(super) fn apply_checked(&mut self, event: ActivityEvent) {
        if let Err(c) = self.apply(event) {
            self.notices.fail(Domain::Transport, c.to_string());
        }
    }

    /// A studio with an empty session in `dir` and no device.
    fn empty(dir: PathBuf) -> Studio {
        Studio {
            dir,
            session: Session {
                next: 1,
                ..Session::default()
            },
            revision: 0,
            media: Arc::new(Library::new()),
            pitch: Default::default(),
            history: history::History::default(),
            on_change: None,
            dirty: DirtyFlags::default(),
            overridden: None,
            strip_view: None,
            selected: None,
            selected_tracks: Vec::new(),
            activity: Activity::Idle,
            rec_tracks: Vec::new(),
            auto_arm: false,
            touches: Vec::new(),
            prefs: Prefs::default(),
            catalog: Arc::new(bitdepth_plugins::scan()),
            plugins: MainThread::new(PluginHost::new()),
            presets: Vec::new(),
            plugin_states: Vec::new(),
            named_presets: Vec::new(),
            views: plugin_view::Views::default(),
            midi_take: None,
            capture: None,
            capture_state: CaptureState::default(),
            scan: None,
            rig: None,
            device: DeviceState::Opening,
            job: None,
            notices: notice::Notices::default(),
            project: project::Project::default(),
            launch_problem: None,
            develop: Default::default(),
            builds: HashMap::new(),
            reloads: Vec::new(),
            uncarried: HashMap::new(),
            ara_status: "[]".into(),
            chat_inbox: Default::default(),
            midi_sources: Vec::new(),
            live_ids: Default::default(),
            #[cfg(test)]
            trace: Trace::default(),
        }
    }

    /// The session changed: it is unsaved until ⌘S, and the recovery
    /// journal catches up on the next poll (see `project.rs`).
    fn save(&mut self) {
        #[cfg(test)]
        {
            self.trace.saves += 1;
        }
        self.revision = self.revision.wrapping_add(1);
        self.project.changed();
        self.notify();
    }

    fn notify(&mut self) {
        if self.on_change.is_some() {
            self.dirty.mark(DirtyFlags::WAKE);
        }
    }

    /// Where track `id` is in the session.
    fn track_index(&self, id: u32) -> Result<usize, String> {
        let at = self.session.tracks.iter().position(|t| t.id == id);
        at.ok_or_else(|| "no such track".to_string())
    }

    fn rig(&mut self) -> Result<&mut Rig, String> {
        self.rig
            .as_mut()
            .ok_or_else(|| "no audio device: pick one in Audio settings (⌘,)".to_string())
    }

    /// Recompile the engine graph from the session.
    fn rebuild(&mut self) {
        self.trace_engine("graph");
        self.request_pitch();
        self.restore_insert_states();
        let io = self.io();
        // Open and close plugins to match the session; off the main thread
        // that waits for the next poll there.
        let mut fresh = HashMap::new();
        let mut placed = false;
        let block = self.rig.as_ref().map(Rig::block);
        match (self.plugins.get(), block) {
            (Some(host), Some((rate, max))) => {
                let mut errors = Vec::new();
                // ARA documents follow the session first, so an instance
                // opened now binds to an up-to-date graph; one whose
                // track's clips changed reopens (see ara/mod.rs).
                let name = self
                    .dir
                    .file_name()
                    .map_or_else(|| "Bloom".to_string(), |n| n.to_string_lossy().into_owned());
                let stale = host.ara.update(
                    &self.session.tracks,
                    &self.media,
                    &self.session.transport,
                    &self.session.ara,
                    &name,
                );
                for uid in stale {
                    host.unload(uid);
                }
                fresh = host.sync(&self.session.tracks, &self.catalog, rate, max, &mut errors);
                host.ara.settle();
                placed = crate::plugins::place_automation(&mut self.session.tracks, &host.labels());
                if let Some(e) = errors.pop() {
                    self.notices
                        .fail(Domain::Plugin, format!("could not load a plugin: {e}"));
                }
                self.dirty.clear(DirtyFlags::PLUGINS);
            }
            _ => self.dirty.mark(DirtyFlags::PLUGINS),
        }
        if placed {
            // The next save keeps the placed lanes by index.
            self.save();
        }
        let live_mpe = self.live_mpe();
        if let (Some(host), Some((rate, _))) = (self.plugins.get(), block) {
            // Freshly loaded plugins start with empty lanes: hand them their
            // envelopes (as they get their notes).
            host.publish(&self.session.tracks);
            host.publish_notes(
                &self.session.tracks,
                self.session.transport.tempo,
                rate,
                live_mpe,
            );
        }
        let (tracks, main_db, transport, media) = (
            &self.session.tracks,
            self.session.main_db,
            &self.session.transport,
            &self.media,
        );
        if let Some(rig) = self.rig.as_mut() {
            rig.master = self.session.main_strip;
            rig.set_tuner(self.strip_view);
            rig.low_latency = self.prefs.low_latency_monitoring;
            if let Err(e) = rig.rebuild(tracks, main_db, transport, media, &io, &mut fresh, None) {
                self.notices.fail(Domain::Engine, e);
            } else {
                self.notices.clear(Domain::Engine);
            }
        }
    }

    /// Send every fader and send its manual level and gate (solo changes
    /// all of them).
    /// Push just these tracks' faders to the engine.
    fn push_track_faders(&mut self, ids: &[u32]) {
        self.trace_engine("track faders");
        let solo = Solo::of(&self.session.tracks);
        let Some(rig) = self.rig.as_mut() else { return };
        for t in self.session.tracks.iter().filter(|t| ids.contains(&t.id)) {
            if !rig.set_fader(
                graph::fader(t.id),
                gain(t.volume_db),
                t.pan,
                solo.fader_gate(t),
            ) {
                self.dirty.mark(DirtyFlags::FADERS);
                return;
            }
        }
    }

    /// Rebuild the graph if a send that is on or automated has no node
    /// yet: one raised from off, or given an envelope, since the graph
    /// was built (a send that is off and has no envelope is not in it).
    /// A send lowered to off keeps its node, silent, until the graph is
    /// next rebuilt: rebuilding at every crossing while a knob is dragged
    /// through the bottom would cost more than the spare node. True if
    /// it rebuilt.
    pub(super) fn wire_sends(&mut self) -> bool {
        let Some(rig) = self.rig.as_ref() else {
            return false;
        };
        let missing = graph::sends(&self.session.tracks)
            .iter()
            .any(|&(track, ret, _)| !rig.has_send(track, ret));
        if missing {
            self.rebuild();
        }
        missing
    }

    /// Bring every fader and send to the session's values (only those that
    /// changed reach the engine). If the command ring fills, the rest wait
    /// for the next poll.
    fn push_faders(&mut self) {
        if self.wire_sends() {
            // The new send's lane starts empty.
            self.publish();
        }
        self.trace_engine("faders");
        self.dirty.clear(DirtyFlags::FADERS);
        let solo = Solo::of(&self.session.tracks);
        let returns: Vec<u32> = self
            .session
            .tracks
            .iter()
            .filter(|t| t.is_return())
            .map(|t| t.id)
            .collect();
        let Some(rig) = self.rig.as_mut() else { return };
        for t in &self.session.tracks {
            // Sends exist only into the returns after this track.
            let own = returns.iter().position(|r| *r == t.id);
            let ok = rig.set_fader(
                graph::fader(t.id),
                gain(t.volume_db),
                t.pan,
                solo.fader_gate(t),
            ) && returns
                .iter()
                .skip(own.map_or(0, |i| i + 1))
                .all(|&r| rig.set_send(t.id, r, gain(t.send_db(r)), solo.send_gate(t)));
            if !ok {
                self.dirty.mark(DirtyFlags::FADERS);
                return;
            }
        }
        if !rig.set_fader(
            graph::MAIN,
            gain(self.session.main_db),
            self.session.main_strip.pan,
            1.0,
        ) {
            self.dirty.mark(DirtyFlags::FADERS);
        }
    }

    /// Load every clip's (and freeze's) file not loaded yet.
    fn load_media(&mut self) {
        // Clip repetitions and splits often share an audio file. Decode each distinct file once.
        let missing: std::collections::BTreeSet<_> = self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| &c.file).chain(t.frozen.iter()))
            .filter(|f| !f.is_empty() && !self.media.contains_key(*f))
            .collect();
        for f in missing {
            match media::load(&self.dir, f) {
                Ok(m) => {
                    Arc::make_mut(&mut self.media).insert(f.clone(), m);
                }
                Err(e) => self
                    .notices
                    .fail(Domain::Media, format!("could not read a clip's audio: {e}")),
            }
        }
    }

    /// Ask the pitch worker for every pitched clip's render not made yet
    /// (exactly those: a superseded one is not rendered), and let go of
    /// renders no clip plays any more.
    fn request_pitch(&mut self) {
        let mut playing = std::collections::BTreeSet::new();
        let mut jobs: Vec<media::pitch::Job> = Vec::new();
        for c in self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.pitch_cents() != 0)
        {
            let key = c.source().into_owned();
            if !self.media.contains_key(&key) && !jobs.iter().any(|j| j.key == key) {
                if let Some(source) = self.media.get(&c.file) {
                    jobs.push(media::pitch::Job {
                        key: key.clone(),
                        source: source.clone(),
                        cents: c.pitch_cents(),
                    });
                }
            }
            playing.insert(key);
        }
        if self
            .media
            .keys()
            .any(|k| media::pitch::is_pitched(k) && !playing.contains(k))
        {
            Arc::make_mut(&mut self.media)
                .retain(|k, _| !media::pitch::is_pitched(k) || playing.contains(k));
        }
        self.pitch.want(jobs, self.on_change.clone());
    }

    /// Put finished pitch renders in the library and play them, if their
    /// clips still want them (and their file was not reloaded meanwhile).
    fn take_pitched(&mut self) {
        let done = self.pitch.take();
        if done.is_empty() {
            return;
        }
        let mut placed = false;
        for d in done {
            let file = d.key.split('\0').next().unwrap_or_default();
            let current = self
                .media
                .get(file)
                .is_some_and(|m| Arc::ptr_eq(m, &d.source));
            let wanted = self
                .session
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .any(|c| c.pitch_cents() != 0 && c.source() == d.key.as_str());
            if current && wanted {
                Arc::make_mut(&mut self.media).insert(d.key, d.media);
                placed = true;
            }
        }
        if placed {
            self.rebuild();
            self.notify();
        }
    }

    /// Tell the engine the tempo, metronome and loop.
    fn sync_transport(&mut self) {
        let t = self.session.transport.clone();
        if let Some(rig) = self.rig.as_mut() {
            rig.set_tempo(t.tempo);
            rig.set_metronome(t.metronome, t.num, t.den);
            rig.set_loop(loop_region(&t));
        }
    }

    /// The playhead in beats.
    fn beat(&self) -> f64 {
        let seconds = self.rig.as_ref().map_or(0.0, Rig::position);
        seconds * self.session.transport.tempo / 60.0
    }

    /// Use the chosen devices: move the running engine there, or open one.
    fn open_device(&mut self) {
        if self.activity.is_rendering() {
            self.notices
                .fail(Domain::Device, "wait for the render to finish");
            return;
        }
        if !self.activity.is_idle() {
            self.halt();
        }
        self.device_event(DeviceEvent::Reopen);
        if let Some(rig) = self.rig.as_mut() {
            let switched = rig.switch(&self.prefs.device);
            // A refused switch can leave the old device running.
            let status = rig.status().clone();
            self.device_event(match status.problem {
                None => DeviceEvent::Opened { rig: status.output },
                Some(p) => DeviceEvent::CouldNotOpen(p),
            });
            if let Err(e) = switched {
                self.notices.fail(
                    Domain::Device,
                    format!("could not switch audio devices: {e}"),
                );
            } else if let Some(input_off) = status.input_problem {
                self.notices
                    .raise(Domain::Device, Level::Warning, input_off);
            }
            self.rebuild();
            return;
        }
        match Rig::open(&self.prefs.device) {
            Ok(rig) => self.attach(rig),
            Err(e) => self.device_event(DeviceEvent::CouldNotOpen(e)),
        }
    }

    /// Move the device machine; the device domain's notice follows it:
    /// opening is a status (also at launch, the initial state), a failure
    /// an error, and opening clears both.
    fn device_event(&mut self, event: DeviceEvent) {
        let step = match DeviceMachine::step(&self.device, &event) {
            Ok(step) => step,
            Err(refused) => return self.notices.fail(Domain::Device, refused.to_string()),
        };
        let moved = !step.effects.is_empty();
        match &step.next {
            DeviceState::Opening
                if self
                    .notices
                    .get(Domain::Device)
                    .is_none_or(|n| n.level != Level::Status) =>
            {
                self.notices.raise(
                    Domain::Device,
                    Level::Status,
                    DeviceState::opening_notice(MACOS),
                )
            }
            DeviceState::Open { .. }
                if moved && !matches!(self.device, DeviceState::Open { .. }) =>
            {
                self.notices.clear(Domain::Device)
            }
            DeviceState::Failed { reason } if moved => {
                self.notices.fail(Domain::Device, reason.text(MACOS))
            }
            DeviceState::Opening | DeviceState::Open { .. } | DeviceState::Failed { .. } => {}
        }
        self.device = step.next;
        for effect in step.effects {
            match effect {
                DeviceEffect::Notify => self.notify(),
            }
        }
    }

    /// Start playing the session on a newly opened rig.
    fn attach(&mut self, rig: Rig) {
        // The device opened: its waiting notice goes; a problem from the
        // launch itself is shown.
        self.device_event(DeviceEvent::Opened {
            rig: rig.status().output.clone(),
        });
        self.notify();
        self.rig = Some(rig);
        if let Some(p) = self.launch_problem.take() {
            self.notices.fail(Domain::Project, p);
        }
        self.load_media();
        self.sync_transport();
        self.rebuild();
        self.push_faders();
        if self.prefs.setup_pending {
            // First run on this rig: find what is plugged in, then set it up (see io.rs).
            if let Err(e) = self.begin_setup_scan() {
                self.notices.fail(Domain::Device, e);
            }
        }
    }

    fn add(&mut self, kind: Kind) -> u32 {
        self.checkpoint("Add track", None);
        let id = self.place_track(kind);
        self.save();
        self.rebuild();
        id
    }

    /// Put a new `kind` track in the session and select it (no undo step,
    /// no save, no rebuild: the caller's).
    fn place_track(&mut self, kind: Kind) -> u32 {
        let id = self.session.next;
        self.session.next += 1;
        let n = self
            .session
            .tracks
            .iter()
            .filter(|t| t.kind == kind)
            .count()
            + 1;
        let name = match kind {
            Kind::Audio => format!("Audio {n}"),
            Kind::Midi => format!("MIDI {n}"),
            Kind::Return => "Return".to_string(),
            Kind::Group => "Group".to_string(),
        };
        // Returns stay after every other track; a new track goes below the
        // selected one and whatever is in it (but above the returns), into
        // the selected one's group, as in most DAWs.
        let first_return = self
            .session
            .tracks
            .iter()
            .position(Track::is_return)
            .unwrap_or(self.session.tracks.len());
        let below = self
            .selected
            .and_then(|s| self.session.tracks.iter().position(|t| t.id == s))
            .filter(|_| kind != Kind::Return);
        let at = match below {
            None if kind == Kind::Return => self.session.tracks.len(),
            None => first_return,
            Some(i) => {
                crate::session::groups::subtree_end(&self.session.tracks, i).min(first_return)
            }
        };
        let mut t = Track::new(id, kind, name);
        t.group = below
            .map(|i| &self.session.tracks[i])
            .filter(|s| !s.is_return())
            .and_then(|s| s.group);
        // A new audio track arms itself when nothing else is armed, so Record just works.
        t.arm =
            matches!(kind, Kind::Audio | Kind::Midi) && !self.session.tracks.iter().any(|t| t.arm);
        self.session.tracks.insert(at, t);
        self.selected = Some(id);
        id
    }

    /// Stop the transport; a running take is finished and each recorded
    /// track gets a new clip where recording began (on top of what was there).
    /// Whether an armed audio track on Auto monitoring exists (its input
    /// and its clips trade places as playback starts and stops).
    fn auto_input_armed(&self) -> bool {
        self.session
            .tracks
            .iter()
            .any(|t| t.arm && t.kind == Kind::Audio && t.monitor == crate::session::Monitor::Auto)
    }

    fn start_halt(&mut self) -> Option<(Duration, crate::rig::PendingTake)> {
        if self.midi_take.is_some() {
            let stop = self.beat();
            self.checkpoint("Record MIDI", None);
            self.end_midi_take(stop);
            self.save();
            self.rebuild();
        }
        let was_playing = self.activity.is_playing();
        match self.activity {
            Activity::Playing | Activity::Recording | Activity::Capturing => {
                self.apply_checked(ActivityEvent::Stop);
            }
            // A render ends when its thread hands the rig back (see `resume`).
            Activity::Idle | Activity::Rendering => {}
        }
        let start = self.session.transport.seconds(self.session.transport.start);
        let auto_armed = self.auto_input_armed();
        let rig = self.rig.as_mut()?;
        rig.stop(start);
        // Stopped after playback: armed Auto tracks hear their input again.
        if !rig.recording() && was_playing && auto_armed {
            self.rebuild();
        }
        let rig = self.rig.as_mut()?;
        if rig.recording() {
            rig.detach_take()
        } else {
            None
        }
    }

    fn halt(&mut self) {
        if let Some((wait, take)) = self.start_halt() {
            std::thread::sleep(wait);
            let finished = take.finish();
            self.commit_take(finished);
        }
    }
}

/// Follow device changes (unplugs, new defaults, rate changes). A take in
/// progress is finished first, since its input may be gone.
pub fn poll(st: &Shared) {
    let mut s = lock(st);
    // Plugins: catch up on inserts asked for off the main thread, pass
    // editor edits to the audio, and follow latency changes.
    if s.dirty.has(DirtyFlags::FADERS) {
        s.push_faders();
    }
    if s.dirty.has(DirtyFlags::LANES) {
        s.publish();
    }
    let relatency = s.plugins.get().is_some_and(PluginHost::poll);
    if let Some(lost) = s.plugins.get().map(|h| h.uncarried()) {
        s.uncarried = lost;
    }
    if s.dirty.has(DirtyFlags::PLUGINS) || relatency {
        s.rebuild();
    }
    s.apply_presets();
    s.apply_plugin_states();
    s.apply_named_presets();
    s.serve_plugin_views();
    s.poll_develop();
    s.poll_capture();
    s.tick_project();
    s.take_pitched();
    if s.scan.as_ref().is_some_and(|r| r.running) {
        s.poll_scan();
    }
    // A take that stopped on its own is ended by its own thread (see
    // `takes.rs`); this catches it if that thread could not start.
    if s.rig.as_ref().is_some_and(Rig::take_stopped) {
        s.halt();
    }
    let changed = s.rig.as_mut().is_some_and(Rig::poll);
    if changed {
        if s.activity.is_recording() {
            if let Some((wait, take)) = s.start_halt() {
                drop(s);
                std::thread::sleep(wait);
                let finished = take.finish();
                s = lock(st);
                s.commit_take(finished);
            }
        }
        if let Some(status) = s.rig.as_ref().map(|r| r.status().clone()) {
            s.device_event(match status.problem {
                None => DeviceEvent::Opened { rig: status.output },
                Some(p) => DeviceEvent::Lost(p),
            });
        }
        s.rebuild();
        s.notify();
    }
    // A processor that crashed, or put out something that is not a number.
    if let Some(trouble) = s.rig.as_mut().and_then(Rig::engine_trouble) {
        let text = trouble.text(&s.session.tracks);
        s.notices.fail(Domain::Engine, text);
        s.notify();
    }
    // ARA plug-ins: their status for the API, and their transport buttons.
    let (requests, status) = match s.plugins.get() {
        Some(h) => (
            h.ara.requests(),
            serde_json::to_string(&h.ara.status()).ok(),
        ),
        None => (Vec::new(), None),
    };
    if let Some(status) = status {
        s.ara_status = status;
    }
    if requests.is_empty() {
        return;
    }
    let (tempo, idle) = (s.session.transport.tempo, s.activity.is_idle());
    drop(s);
    for r in requests {
        ara_request(st, r, tempo, idle);
    }
}

/// Do what an ARA plug-in's UI asked of the transport (seconds become
/// beats at `tempo`).
fn ara_request(st: &Shared, r: crate::ara::Request, tempo: f64, idle: bool) {
    use crate::ara::Request;
    let beats = |s: f64| s * tempo / 60.0;
    let result = match r {
        Request::Play if idle => start_play(st),
        Request::Play => Ok(()),
        Request::Stop => {
            stop(st);
            Ok(())
        }
        Request::Locate(at) => {
            set_start(st, beats(at));
            Ok(())
        }
        Request::Cycle(start, len) => set_transport(st, |t| {
            t.loop_start = beats(start);
            t.loop_len = beats(len);
        }),
        Request::EnableCycle(on) => set_transport(st, |t| t.looping = on),
    };
    if let Err(e) = result {
        eprintln!("ara: transport request {r:?}: {e}");
    }
}

/// The ARA documents (plug-in, graph, analysis, bound instances), as JSON.
pub fn ara_status(st: &Shared) -> String {
    lock(st).ara_status.clone()
}

/// The loop region in seconds, when looping is on.
fn loop_region(t: &Transport) -> Option<(f64, f64)> {
    t.looping.then(|| {
        (
            t.seconds(t.loop_start),
            t.seconds(t.loop_start + t.loop_len),
        )
    })
}

/// A studio with `tracks` and no device, for tests elsewhere in the crate.
#[cfg(test)]
pub fn test_shared(tracks: Vec<Track>) -> Shared {
    let mut s =
        Studio::empty(std::env::temp_dir().join(format!("bitdepth-test-{}", std::process::id())));
    s.session.tracks = tracks.into();
    Arc::new(Mutex::new(s))
}

pub fn snapshot(st: &Shared) -> Snapshot {
    let mut s = lock(st);
    let plugins = s.plugins.get().map(|h| h.labels()).unwrap_or_default();
    let blocked = s
        .plugins
        .get()
        .map(|h| h.blocked.plugins.clone())
        .unwrap_or_default();
    let latency = match &s.rig {
        Some(r) => s
            .session
            .tracks
            .iter()
            .flat_map(|t| &t.inserts)
            .filter_map(|i| Some((i.uid, r.plugin_latency(i.uid)?)))
            .collect(),
        None => HashMap::new(),
    };
    let (position, device, overloads) = match &s.rig {
        Some(r) => (r.position(), r.status().clone(), r.overloads()),
        None => (0.0, DeviceStatus::default(), 0),
    };
    Snapshot {
        activity: s.activity,
        position,
        device,
        device_state: s.device.clone(),
        overloads,
        folder: s.dir.display().to_string(),
        tracks: s.session.tracks.clone(),
        transport: s.session.transport.clone(),
        main_db: s.session.main_db,
        main_strip: s.session.main_strip,
        knobs: s.session.knobs.clone(),
        strip_view: s.strip_view,
        selected: s.selected,
        selected_tracks: s.selection(),
        rec_tracks: s.rec_tracks.clone(),
        media: s.media.clone(),
        can_undo: s.history.can_undo(),
        can_redo: s.history.can_redo(),
        auto_arm: s.auto_arm,
        beat: s.beat(),
        overridden: s.automation_overridden(),
        io: s.io(),
        scan: s.scan.clone(),
        error: s.notices.problem().map(|n| n.text.clone()),
        status: s.notices.status().map(|n| n.text.clone()),
        notices: s.notices.all().to_vec(),
        take_notice: s.notices.get(Domain::Recording).map(|n| n.text.clone()),
        plugins,
        blocked,
        latency,
        uncarried: s.uncarried.clone(),
        midi_sources: s.midi_sources.clone(),
        midi_prefs: s.prefs.midi.clone(),
        dirty: s.project.dirty,
        recovery: s.project.recovery_offered(),
        recent: s.prefs.recent.clone(),
    }
}

/// Read (and reset) every meter: the UI's frame loop.
pub fn meters(st: &Shared) -> Meters {
    read_meters(st, false)
}

/// Read (and reset) every meter for a tool (HTTP API, scripts): its own
/// peaks, so polling never blanks the mixer's meters.
pub fn probe_meters(st: &Shared) -> Meters {
    read_meters(st, true)
}

fn read_meters(st: &Shared, probe: bool) -> Meters {
    let s = lock(st);
    match &s.rig {
        Some(r) => Meters {
            tracks: s
                .session
                .tracks
                .iter()
                .map(|t| (t.id, r.track_peak(t.id, probe)))
                .collect(),
            main: r.main_peak(probe),
            input: r.input_peak(probe),
        },
        None => Meters {
            tracks: Vec::new(),
            main: 0.0,
            input: 0.0,
        },
    }
}

pub fn stop(st: &Shared) {
    let pending = lock(st).start_halt();
    if let Some((wait, take)) = pending {
        // Let the stop reach the audio thread and close the disk writer without holding `Studio`.
        std::thread::sleep(wait);
        let finished = take.finish();
        lock(st).commit_take(finished);
    }
}

pub fn start_play(st: &Shared) -> Result<(), String> {
    let mut s = lock(st);
    s.check(ActivityEvent::Play)
        .map_err(|c| c.reason.to_string())?;
    let start = s.session.transport.seconds(s.session.transport.start);
    let rig = s.rig()?;
    rig.locate(start);
    rig.play();
    // Armed Auto tracks switch from their input to their takes for playback.
    if s.auto_input_armed() {
        s.rebuild();
    }
    s.apply_checked(ActivityEvent::Play);
    s.notices.clear(Domain::Transport);
    Ok(())
}

/// Record the input onto every armed audio track while the session plays.
pub fn start_record(st: &Shared) -> Result<(), String> {
    let mut s = lock(st);
    // Punch in: record pressed while playing records from the playhead
    // (the take lands where it was pressed, as the start marker moves there).
    if s.activity.is_playing() {
        let here = s.beat();
        s.halt();
        s.session.transport.start = here;
    }
    s.check(ActivityEvent::Record)
        .map_err(|c| c.reason.to_string())?;
    if s.session.tracks.is_empty() {
        s.add(Kind::Audio);
    }
    let (dir, tracks) = (s.dir.clone(), s.session.tracks.clone());
    let io = s.io();
    let audio = tracks.iter().any(|t| t.arm && t.kind == Kind::Audio);
    let midi = tracks.iter().any(|t| t.arm && t.kind == Kind::Midi);
    if !audio && !midi {
        return Err("arm a track first (its red dot button)".into());
    }
    // Nothing begins without a device: a MIDI take begun and left behind
    // became an empty undo step at the next stop.
    s.rig()?;
    if audio {
        s.begin_take(st, &dir, &tracks, &io)?;
    }
    if midi {
        s.begin_midi_take();
    }
    s.rebuild();
    let start = s.session.transport.seconds(s.session.transport.start);
    let rig = s.rig()?;
    rig.locate(start);
    rig.play();
    s.apply_checked(ActivityEvent::Record);
    s.notices.clear(Domain::Transport);
    s.notices.clear(Domain::Recording);
    Ok(())
}

fn set_device(st: &Shared, f: impl FnOnce(&mut crate::prefs::DeviceChoice)) -> Result<(), String> {
    let mut s = lock(st);
    f(&mut s.prefs.device);
    s.notices.clear(Domain::Device);
    if let Err(e) = s.prefs.save() {
        s.notices.fail(Domain::Device, e);
    }
    s.open_device();
    s.notify();
    s.notices
        .error_in(Domain::Device)
        .map_or(Ok(()), |e| Err(e.to_string()))
}
/// This Mac's settings as they stand.
pub fn settings(st: &Shared) -> Prefs {
    lock(st).prefs.clone()
}

/// Make `new` this Mac's settings (keeping Open Recent) and save them: the
/// device reopens if its choice changed, else the graph follows the ports.
/// `new` must have passed `Prefs::check`. Refused, with nothing changed,
/// while the transport runs: a recording must not be cut by a settings change.
pub fn replace_settings(st: &Shared, new: Prefs) -> Result<(), String> {
    let mut s = lock(st);
    if !s.activity.is_idle() {
        return Err(format!("stop first: Bloom is {}", s.activity.as_str()));
    }
    let device_changed = s.prefs.device != new.device;
    s.prefs.take_settings(new);
    s.prefs.save()?;
    s.notices.clear(Domain::Device);
    s.notices.clear(Domain::Engine);
    if device_changed {
        s.open_device();
    } else {
        s.rebuild();
    }
    s.notify();
    let failed = s
        .notices
        .error_in(Domain::Device)
        .or(s.notices.error_in(Domain::Engine));
    failed.map_or(Ok(()), |e| Err(e.to_string()))
}

/// Empty Open Recent (the open project stays first, so it still reopens at launch).
pub fn clear_recent(st: &Shared) -> Result<(), String> {
    let mut s = lock(st);
    let dir = s.dir.clone();
    s.prefs.recent.retain(|d| *d == dir);
    s.notify();
    s.prefs.save()
}

/// Use a fresh scan of the installed plugins (loaded inserts keep playing).
pub fn set_catalog(st: &Shared, catalog: Vec<bitdepth_plugins::PluginInfo>) {
    let mut s = lock(st);
    s.catalog = Arc::new(catalog);
    s.notify();
}

/// Installed catalog snapshot for importers that need to resolve saved plugin ids.
pub fn catalog(st: &Shared) -> Vec<bitdepth_plugins::PluginInfo> {
    lock(st).catalog.as_ref().clone()
}

pub fn set_input(st: &Shared, name: Option<String>) -> Result<(), String> {
    set_device(st, |c| c.input = name)
}
pub fn set_output(st: &Shared, name: Option<String>) -> Result<(), String> {
    set_device(st, |c| c.output = name)
}
pub fn set_buffer(st: &Shared, frames: u32) -> Result<(), String> {
    set_device(st, |c| c.buffer_frames = frames)
}

/// Duplicate track `id` (a group with everything in it) just below it,
/// one undo step: its clips, plugins (with their state), automation, sends
/// and routing, under new ids; the copy is selected. Returns its id.
pub fn duplicate_track(st: &Shared, id: u32) -> Result<u32, String> {
    let mut s = lock(st);
    let (mut next, mut next_clip) = (s.session.next, s.session.next_clip);
    let (span, copies) =
        crate::session::groups::copy_subtree(&s.session.tracks, id, &mut next, &mut next_clip)
            .ok_or("no such track")?;
    s.checkpoint("Duplicate track", None);
    (s.session.next, s.session.next_clip) = (next, next_clip);
    let new = copies[0].id;
    s.session.tracks.splice(span.end..span.end, copies);
    s.selected = Some(new);
    s.save();
    s.rebuild();
    s.push_faders();
    s.notify();
    Ok(new)
}

pub fn new_track(st: &Shared, kind: Kind) -> u32 {
    lock(st).add(kind)
}

pub fn select(st: &Shared, id: u32) {
    let mut s = lock(st);
    if !s.session.tracks.iter().any(|t| t.id == id) {
        return;
    }
    if s.selected_tracks != [id] {
        s.selected_tracks = vec![id];
        s.notify();
    }
    if s.selected != Some(id) {
        s.selected = Some(id);
        if s.strip_view.is_some()
            && s.strip_view != Some(crate::channel_strip::ChannelTarget::Track(id))
        {
            let has_audio = s
                .session
                .tracks
                .iter()
                .any(|t| t.id == id && t.split_instrument().is_none());
            s.strip_view = has_audio.then_some(crate::channel_strip::ChannelTarget::Track(id));
            s.rebuild();
        }
        s.notify();
    }
}

/// Change the transport; an invalid result is refused and nothing changes.
pub fn set_transport(st: &Shared, f: impl FnOnce(&mut Transport)) -> Result<(), String> {
    let mut s = lock(st);
    let mut t = s.session.transport.clone();
    f(&mut t);
    t.check()?;
    if t != s.session.transport {
        // Dragging the tempo or the loop is one step; the start marker is
        // where you are, not an edit.
        if (Transport {
            start: s.session.transport.start,
            ..t.clone()
        }) != s.session.transport
        {
            s.checkpoint(
                "Change tempo, meter or loop",
                Some(history::key("transport")),
            );
        }
        let tempo_changed = t.tempo != s.session.transport.tempo;
        if let Some(rig) = s.rig.as_mut() {
            if tempo_changed {
                rig.set_tempo(t.tempo);
            }
            rig.set_metronome(t.metronome, t.num, t.den);
            rig.set_loop(loop_region(&t));
        }
        s.session.transport = t;
        s.save();
        // Clips sit in beats and notes play in frames: a new tempo re-times
        // the MIDI notes and the audio clips' song positions.
        if tempo_changed {
            s.rebuild();
        }
    }
    Ok(())
}

/// Set the start marker (beats); while playing, jump there.
pub fn set_start(st: &Shared, beat: f64) {
    let mut s = lock(st);
    s.session.transport.start = beat.max(0.0);
    let at = s.session.transport.seconds(s.session.transport.start);
    if let Some(rig) = s.rig.as_mut() {
        rig.locate(at);
    }
    s.save();
}

/// Change one track: an undo step if it changes anything. Mute and solo
/// go to the faders; arm, monitoring, input and pre/post changes rebuild
/// the graph.
pub fn edit_track(st: &Shared, id: u32, f: impl FnOnce(&mut Track)) -> Result<(), String> {
    let mut s = lock(st);
    let i = s.track_index(id)?;
    let mut t = s.session.tracks[i].clone();
    f(&mut t);
    if t.parked_plugin_input.is_some() {
        t.arm = false;
        t.monitor = crate::session::Monitor::Off;
    }
    if t.is_group() {
        // A group has no input to record or monitor.
        t.arm = false;
    }
    t.volume_db = t.volume_db.clamp(-70.0, 6.0);
    t.pan = t.pan.clamp(-1.0, 1.0);
    for v in t.sends.values_mut() {
        *v = v.clamp(-70.0, 6.0);
    }
    t.sends.retain(|_, v| *v > -70.0);
    let was = &s.session.tracks[i];
    if t == *was {
        return Ok(());
    }
    let routing =
        (was.arm, was.monitor, &was.input, was.pre) != (t.arm, t.monitor, &t.input, t.pre);
    s.checkpoint("Edit track", None);
    s.session.tracks[i] = t;
    s.save();
    if routing {
        s.rebuild();
    }
    s.push_faders();
    Ok(())
}

pub fn set_main_volume(st: &Shared, db: f32) {
    let mut s = lock(st);
    s.checkpoint("Main volume", Some(history::key("main")));
    s.session.main_db = db.clamp(-70.0, 6.0);
    s.save();
    s.push_faders();
}
pub fn toggle_arm(st: &Shared, id: u32) -> Result<(), String> {
    edit_track(st, id, |t| t.arm = !t.arm)
}
pub fn toggle_mute(st: &Shared, id: u32) -> Result<(), String> {
    edit_track(st, id, |t| t.mute = !t.mute)
}
pub fn rename(st: &Shared, id: u32, name: &str) -> Result<(), String> {
    edit_track(st, id, |t| t.name = name.to_string())
}

/// Delete track `id`; a group goes with everything in it.
pub fn delete(st: &Shared, id: u32) {
    let mut s = lock(st);
    let Some(span) = crate::session::groups::subtree(&s.session.tracks, id) else {
        return;
    };
    let gone: Vec<u32> = s.session.tracks[span.clone()]
        .iter()
        .map(|t| t.id)
        .collect();
    if s.activity.is_recording()
        && s.session
            .tracks
            .iter()
            .any(|t| t.plugin_input.is_some_and(|p| gone.contains(&p.track)))
    {
        return;
    }
    s.checkpoint("Delete track", None);
    s.session.tracks.drain(span.clone());
    for id in &gone {
        s.forget_track(*id);
    }
    if s.selected.is_some_and(|sel| gone.contains(&sel)) {
        s.selected = s
            .session
            .tracks
            .get(span.start)
            .or(s.session.tracks.last())
            .map(|t| t.id);
    }
    s.save();
    s.rebuild();
    s.push_faders();
}

/// Load this Mac's settings and the last project opened (at first,
/// `~/Music/Bitdepth/Untitled`) or `project` (`--project`: opened if it
/// is one, else a new project there), and open the saved audio device
/// (`buffer_frames` overrides its buffer).
pub fn load(buffer_frames: Option<u32>, project: Option<PathBuf>) -> Result<Shared, String> {
    let (prefs, prefs_problem) = Prefs::load();
    let (dir, file, project_problem) = match project {
        Some(dir) => (dir.clone(), project::given_project(&dir)?, None),
        None => project::launch_project(&prefs.recent, &crate::projects::root())?,
    };
    let fresh = file.tracks.is_empty() && file.next <= 1;
    let mut s = Studio::empty(dir);
    // Shown once the device is open (until then the window says it is waiting for it).
    s.launch_problem = project_problem.or(prefs_problem);
    s.adopt(file);
    s.prefs = prefs;
    if let Some(frames) = buffer_frames {
        s.prefs.device.buffer_frames = frames;
    }
    if fresh {
        // A new set starts with two returns, A and B, as in Ableton.
        s.add(Kind::Return);
        s.add(Kind::Return);
        s.selected = None;
        if let Err(e) = s.save_project() {
            s.notices.fail(Domain::Project, e);
        }
    }
    // Opening a set is not an undo step.
    s.history = history::History::default();
    s.launch();
    let choice = s.prefs.device.clone();
    let st = Arc::new(Mutex::new(s));
    open_in_background(st.clone(), choice)?;
    Ok(st)
}

/// Whether the platform's notices and hints are macOS's.
const MACOS: bool = cfg!(target_os = "macos");

/// Open the device on its own thread, retrying until it opens, and the
/// window and API stay up meanwhile. If it opens without the chosen
/// input (which cannot run at the output's rate), the window says so.
#[cfg(not(target_arch = "wasm32"))]
fn open_in_background(st: Shared, choice: crate::prefs::DeviceChoice) -> Result<(), String> {
    lock(&st).device_event(DeviceEvent::Reopen);
    std::thread::Builder::new()
        .name("bitdepth-open-device".into())
        .spawn(move || loop {
            let rig = Rig::open(&choice);
            let mut s = lock(&st);
            if s.rig.is_some() {
                return;
            }
            match rig {
                Ok(rig) => {
                    let input_off = rig.status().input_problem.clone();
                    s.attach(rig);
                    if let Some(off) = input_off {
                        s.notices.raise(Domain::Device, Level::Warning, off);
                        s.notify();
                    }
                    return;
                }
                Err(e) => s.device_event(DeviceEvent::CouldNotOpen(e)),
            }
            drop(s);
            std::thread::sleep(Duration::from_secs(3));
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn open_in_background(st: Shared, choice: crate::prefs::DeviceChoice) -> Result<(), String> {
    let rig = Rig::open(&choice)?;
    lock(&st).attach(rig);
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub fn load_web(
    file: crate::session::Session,
) -> Result<
    (
        Shared,
        Option<Arc<Mutex<Option<Box<bitdepth_engine::AudioEngine>>>>>,
    ),
    String,
> {
    let mut s = Studio::empty(PathBuf::from("/web-session"));
    let preloaded = crate::web::take_web_media();
    if !preloaded.is_empty() {
        Arc::make_mut(&mut s.media).extend(preloaded.into_iter().map(|(k, m)| (k, Arc::new(m))));
    }
    s.adopt(file);
    s.history = history::History::default();
    let choice = s.prefs.device.clone();
    let st = Arc::new(Mutex::new(s));
    open_in_background(st.clone(), choice)?;
    let engine = lock(&st).rig.as_ref().and_then(|r| r.web_engine());
    Ok((st, engine))
}

pub fn show_strip(st: &Shared, target: Option<crate::channel_strip::ChannelTarget>) {
    let mut s = lock(st);
    if s.strip_view != target {
        s.strip_view = target;
        s.rebuild();
        s.notify();
    }
}
pub fn selected_tuner(st: &Shared) -> Result<crate::channel_strip::ChannelTarget, String> {
    let mut s = lock(st);
    let target = s
        .strip_view
        .or_else(|| s.selected.map(crate::channel_strip::ChannelTarget::Track))
        .unwrap_or(crate::channel_strip::ChannelTarget::Main);
    if let crate::channel_strip::ChannelTarget::Track(id) = target {
        let t = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .ok_or("Select a channel to tune")?;
        if t.split_instrument().is_some() || t.parked_plugin_input.is_some() {
            return Err("Select a connected stereo return to tune its signal".into());
        }
    }
    if s.strip_view != Some(target) {
        s.strip_view = Some(target);
        s.rebuild();
        s.notify();
    }
    Ok(target)
}

pub fn strip_pitch(st: &Shared) -> Option<(f64, std::sync::Arc<crate::channel_strip::PitchFeed>)> {
    let s = lock(st);
    let r = s.rig.as_ref()?;
    let (_, feed) = r.tuner.as_ref()?;
    Some((r.status().sample_rate, feed.clone()))
}
pub fn set_strip(
    st: &Shared,
    target: crate::channel_strip::ChannelTarget,
    settings: crate::channel_strip::Settings,
) {
    let mut s = lock(st);
    let was_active = match target {
        crate::channel_strip::ChannelTarget::Main => s.session.main_strip.strip.active(),
        crate::channel_strip::ChannelTarget::Track(id) => {
            match s.session.tracks.iter().find(|t| t.id == id) {
                Some(t) => t.strip.active(),
                None => return,
            }
        }
    };
    s.checkpoint("Channel strip", Some(history::key(("strip", target))));
    match target {
        crate::channel_strip::ChannelTarget::Main => s.session.main_strip.strip = settings,
        crate::channel_strip::ChannelTarget::Track(id) => {
            let Some(t) = s.session.tracks.iter_mut().find(|t| t.id == id) else {
                return;
            };
            t.strip = settings;
        }
    }
    s.save();
    let live_updated = was_active
        && settings.active()
        && s.rig
            .as_mut()
            .is_some_and(|r| r.set_strip_settings(target, settings));
    if !live_updated {
        s.rebuild();
    }
}
/// The main limiter: on/off and its ceiling (dBTP, clamped to the accepted range).
pub fn set_main_limiter(st: &Shared, on: Option<bool>, ceiling_db: Option<f32>) {
    let mut s = lock(st);
    let mut m = s.session.main_strip;
    if let Some(v) = on {
        m.limiter = v;
    }
    if let Some(c) = ceiling_db.filter(|c| c.is_finite()) {
        m.ceiling_db = c.clamp(
            *crate::channel_strip::CEILING_RANGE.start(),
            *crate::channel_strip::CEILING_RANGE.end(),
        );
    }
    if m == s.session.main_strip {
        return;
    }
    s.checkpoint("Main limiter", None);
    s.session.main_strip = m;
    s.save();
    s.rebuild();
}
pub fn set_master_pan(st: &Shared, pan: f32) {
    let mut s = lock(st);
    let pan = pan.clamp(-1., 1.);
    if pan == s.session.main_strip.pan {
        return;
    }
    // One drag of the slider is one step.
    s.checkpoint("Main balance", Some(history::key("main pan")));
    s.session.main_strip.pan = pan;
    s.save();
    s.push_faders();
}

/// Low-latency monitoring on or off (a preference; the graph follows at once).
pub fn set_low_latency(st: &Shared, on: bool) -> Result<(), String> {
    let mut s = lock(st);
    s.prefs.low_latency_monitoring = on;
    s.prefs.save()?;
    s.rebuild();
    Ok(())
}
