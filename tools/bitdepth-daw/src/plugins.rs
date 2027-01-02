//! The plugins loaded into the session: the catalog of what is installed
//! (Bitdepth's first), and each insert's main-thread control — its
//! parameters, presets, state and editor. The audio halves live in the
//! engine; a control lives here, on the main thread, until its processor
//! has left the engine.
//!
//! Plugin controls must stay on the thread that opened them (VST3's
//! rule), so the host is reachable only from the main thread:
//! [`MainThread`] checks every access. Work asked for from elsewhere
//! (an API request) is picked up by the next `poll` on the main thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, ThreadId};
use std::time::Duration;

use crate::Instant;

use bitdepth_engine::automation::{Lane, LaneWriter};
use bitdepth_engine::Processor;
use bitdepth_plugins::{EditorOwner, Insert as Loaded, InsertControl, PluginInfo};

use crate::processors::{NotesWriter, Sequenced, Timed, TimedExpr, TimedNoteExpr};
use crate::session::{ExprKind, Insert, Kind, Track};

/// Plugin parameters a lane can automate (each one costs a lane).
pub const AUTOMATABLE: usize = 256;
/// How long a removed plugin's control outlives its processor's retirement.
const LINGER: Duration = Duration::from_secs(3);

/// A value usable only on the thread that made it.
pub struct MainThread<T> {
    owner: ThreadId,
    value: T,
}

// SAFETY: the value is only reached through `get`, which refuses every
// thread but its owner's; moving the wrapper itself moves no access.
unsafe impl<T> Send for MainThread<T> {}

impl<T> MainThread<T> {
    pub fn new(value: T) -> Self {
        MainThread {
            owner: thread::current().id(),
            value,
        }
    }

    /// The value, if this is its thread.
    pub fn get(&mut self) -> Option<&mut T> {
        (thread::current().id() == self.owner).then_some(&mut self.value)
    }
}

/// What the window shows of a loaded plugin: its parameters' names (the
/// automatable ones) and its presets.
#[derive(Debug, Default)]
pub struct Labels {
    pub output_buses: Vec<String>,
    pub params: Vec<String>,
    /// The same parameters' stable IDs (the format's), by index.
    pub param_ids: Vec<u32>,
    /// Parameter indices that the plugin exposes in a generic editor.
    pub visible_params: Vec<u32>,
    pub presets: Vec<String>,
}

/// Every loaded insert's labels, by uid (shared, cheap to copy per frame).
pub type AllLabels = HashMap<u32, Arc<Labels>>;

/// One loaded insert: its control, its parameters' lane writers, its labels.
pub struct Plugin {
    pub stereo_outputs: u8,
    pub control: InsertControl,
    pub lanes: Vec<LaneWriter>,
    pub labels: Arc<Labels>,
    /// A MIDI track's instrument (its first plugin) plays the track's notes.
    pub notes: Option<NotesWriter>,
}

impl Plugin {
    /// Snapshot a hosted component and refresh manual values, including edits
    /// still queued for a silent processor. An unreadable blob stays intact.
    pub fn capture(&mut self, ins: &mut Insert) -> bool {
        let pending = self.control.pending_values();
        let saved = self.control.save_state().ok();
        if !ins.values.is_empty() {
            for index in 0..self.control.params().len() {
                let id = self.control.params()[index].id.0;
                if let Some(slot) = ins.values.get_mut(&id) {
                    if let Some(value) = self.control.value(index as u32).filter(|v| v.is_finite())
                    {
                        *slot = value;
                    }
                }
            }
        }
        for (id, value, program) in pending {
            if program {
                ins.values.clear();
            }
            ins.values.insert(id, value);
        }
        if let Some(bytes) = saved {
            if bytes.as_slice() != ins.state.as_slice() {
                ins.state = bytes.into();
            }
            true
        } else {
            false
        }
    }

    /// The UI thread is the sole producer. Reserving room for this snapshot
    /// before the first change keeps a busy queue from partially applying it.
    pub fn check_restore(&self, ins: &Insert) -> Result<(), String> {
        let mut count = 0;
        for info in self.control.params().iter().filter(|p| !p.read_only) {
            if let Some(value) = ins.values.get(&info.id.0) {
                if !value.is_finite() {
                    return Err("the saved parameter value is not finite".into());
                }
                count += 1;
            }
        }
        if !self.control.can_queue_edits(count) {
            return Err("the plugin's parameter queue is full; try again".into());
        }
        Ok(())
    }

    /// The same restore path serves newly opened inserts, scenes and undo.
    pub fn restore(&mut self, ins: &Insert) -> Result<(), String> {
        self.check_restore(ins)?;
        if !ins.state.is_empty() {
            self.control.load_state(&ins.state)?;
        }
        self.apply_values(ins)
    }

    pub fn restore_values(&mut self, ins: &Insert) -> Result<(), String> {
        self.check_restore(ins)?;
        self.apply_values(ins)
    }

    fn apply_values(&mut self, ins: &Insert) -> Result<(), String> {
        // Program selection can reset other parameters. Apply it first, then
        // overlay any individual edits using the current plugin's own IDs.
        let mut changed_program = false;
        for program in [true, false] {
            for index in 0..self.control.params().len() {
                let info = &self.control.params()[index];
                if info.read_only || info.program != program {
                    continue;
                }
                if let Some(&value) = ins.values.get(&info.id.0) {
                    if !changed_program
                        && self
                            .control
                            .value(index as u32)
                            .is_some_and(|v| (v - value).abs() < 1e-9)
                    {
                        continue;
                    }
                    changed_program |= program;
                    if !self.control.set_value(index as u32, value) {
                        return Err("could not restore the plugin's parameter values".into());
                    }
                }
            }
        }
        Ok(())
    }
}

/// What became of one insert's plugin: loaded, or refused (and not
/// retried until the insert names another plugin, goes, or another
/// project opens). One per insert uid, so an insert cannot be loaded and
/// failed at once.
pub enum Slot {
    Loaded(Box<Plugin>),
    Failed { plugin: String },
}

pub struct PluginHost {
    slots: HashMap<u32, Slot>,
    labels: Arc<AllLabels>,
    /// Removed plugins, kept until their processors are surely retired.
    lingering: Vec<(Instant, Plugin)>,
    /// Plugins that crashed the app while loading (not loaded again).
    pub blocked: crate::safe_mode::Blocklist,
    /// Development builds: plugins (by id) opened from another bundle
    /// than the installed one (see develop/install.rs).
    builds: HashMap<String, PathBuf>,
    /// ARA plug-ins' documents and the instances bound to them.
    pub ara: crate::ara::AraHost,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        PluginHost {
            slots: HashMap::new(),
            labels: Arc::default(),
            lingering: Vec::new(),
            blocked: crate::safe_mode::Blocklist::load(),
            builds: HashMap::new(),
            ara: crate::ara::AraHost::default(),
        }
    }

    /// Let go of removed plugins once it is safe: their processors have
    /// surely left the engine (`LINGER`) AND nothing on the window still
    /// holds them. A plugin's labels are shared with the dock's editor
    /// slot and the window's snapshot; while either holds them an editor
    /// may still be open on the plugin, and dropping the plugin first
    /// would leave the editor calling unloaded code (a crash when an idle
    /// window drew no frame within `LINGER`).
    fn retire(&mut self) {
        self.lingering
            .retain(|(at, p)| at.elapsed() < LINGER || Arc::strong_count(&p.labels) > 1);
    }

    /// Open `plugin` from `bundle` from now on (a development build).
    pub fn load_from(&mut self, plugin: &str, bundle: PathBuf) {
        self.builds.insert(plugin.to_string(), bundle);
    }

    /// Close insert `uid`'s plugin so the next sync opens it again (from
    /// its session state); a failure to open it before is forgotten.
    pub fn unload(&mut self, uid: u32) {
        self.ara.unbind(uid);
        if let Some(Slot::Loaded(p)) = self.slots.remove(&uid) {
            Arc::make_mut(&mut self.labels).remove(&uid);
            self.lingering.push((Instant::now(), *p));
        }
    }

    /// Insert `uid`'s plugin, if it is loaded.
    pub fn plugin(&self, uid: u32) -> Option<&Plugin> {
        match self.slots.get(&uid)? {
            Slot::Loaded(p) => Some(p),
            Slot::Failed { .. } => None,
        }
    }

    pub fn plugin_mut(&mut self, uid: u32) -> Option<&mut Plugin> {
        match self.slots.get_mut(&uid)? {
            Slot::Loaded(p) => Some(p),
            Slot::Failed { .. } => None,
        }
    }

    pub fn is_loaded(&self, uid: u32) -> bool {
        self.plugin(uid).is_some()
    }

    /// Every loaded plugin.
    pub fn plugins_mut(&mut self) -> impl Iterator<Item = &mut Plugin> {
        self.slots.values_mut().filter_map(|s| match s {
            Slot::Loaded(p) => Some(&mut **p),
            Slot::Failed { .. } => None,
        })
    }

    /// Open every insert the session has that is not loaded (restoring its
    /// state), and let go of the ones it no longer has. Returns the new
    /// processors, by insert uid, for the next graph build.
    pub fn sync(
        &mut self,
        tracks: &[Track],
        catalog: &[PluginInfo],
        sample_rate: f64,
        max_block: usize,
        errors: &mut Vec<String>,
    ) -> HashMap<u32, Box<dyn Processor>> {
        let want: Vec<(&Track, &Insert)> = tracks
            .iter()
            .flat_map(|t| t.inserts.iter().map(move |i| (t, i)))
            .collect();
        let instruments: Vec<u32> = tracks
            .iter()
            .filter(|t| t.kind == Kind::Midi)
            .filter_map(|t| t.inserts.first())
            .map(|i| i.uid)
            .collect();
        let keep: Vec<u32> = want.iter().map(|(_, i)| i.uid).collect();
        for uid in self
            .slots
            .keys()
            .copied()
            .filter(|u| !keep.contains(u))
            .collect::<Vec<_>>()
        {
            self.unload(uid);
            self.slots.remove(&uid);
        }
        self.retire();
        // A refusal stands while the insert still names that plugin.
        self.slots.retain(|uid, slot| match slot {
            Slot::Loaded(_) => true,
            Slot::Failed { plugin } => want
                .iter()
                .any(|(_, i)| i.uid == *uid && i.plugin == *plugin),
        });
        let mut fresh = HashMap::new();
        for (track, ins) in want {
            if self.slots.contains_key(&ins.uid) || self.blocked.blocked(&ins.plugin) {
                continue;
            }
            let instrument = instruments.contains(&ins.uid);
            let from = self.builds.get(&ins.plugin).map(PathBuf::as_path);
            // An audio track's plugin may speak ARA: offered the track's clips.
            let ara = crate::ara::eligible(track).then_some((&mut self.ara, track.id));
            match Self::prepare(ins, catalog, from, sample_rate, max_block, instrument, ara) {
                Ok((processor, plugin)) => {
                    self.replace(ins.uid, plugin);
                    fresh.insert(ins.uid, processor);
                }
                Err(e) => {
                    self.slots.insert(
                        ins.uid,
                        Slot::Failed {
                            plugin: ins.plugin.clone(),
                        },
                    );
                    errors.push(format!("{}: {e}", ins.name));
                }
            }
        }
        fresh
    }

    /// Open `ins` (from bundle `from` instead of the installed one, if given)
    /// under safe mode's guard.
    pub fn prepare(
        ins: &Insert,
        catalog: &[PluginInfo],
        from: Option<&Path>,
        rate: f64,
        block: usize,
        instrument: bool,
        ara: Option<(&mut crate::ara::AraHost, u32)>,
    ) -> Result<(Box<dyn Processor>, Plugin), String> {
        let (processor, mut plugin) = crate::safe_mode::guarded(&ins.plugin, || {
            Self::open(ins, catalog, from, rate, block, ara)
        })?;
        let processor: Box<dyn Processor> = if instrument {
            let (seq, notes) = Sequenced::new(Box::new(processor));
            plugin.notes = Some(notes);
            Box::new(seq)
        } else {
            Box::new(processor)
        };
        Ok((processor, plugin))
    }

    pub fn replace(&mut self, uid: u32, plugin: Plugin) {
        Arc::make_mut(&mut self.labels).insert(uid, plugin.labels.clone());
        if let Some(Slot::Loaded(old)) = self.slots.insert(uid, Slot::Loaded(Box::new(plugin))) {
            self.lingering.push((Instant::now(), *old));
        }
    }

    fn open(
        ins: &Insert,
        catalog: &[PluginInfo],
        from: Option<&Path>,
        sample_rate: f64,
        max_block: usize,
        ara: Option<(&mut crate::ara::AraHost, u32)>,
    ) -> Result<(bitdepth_plugins::InsertProcessor, Plugin), String> {
        // By the id, not its text: a class id reads in either case.
        let id = ins.plugin.parse::<bitdepth_plugins::PluginId>();
        let installed = catalog
            .iter()
            .find(|p| id.as_ref() == Ok(&p.id))
            .ok_or("not installed on this computer")?;
        let build = from.map(|b| PluginInfo {
            id: bitdepth_plugins::PluginId::Bundle(b.to_path_buf()),
            ..installed.clone()
        });
        let info = build.as_ref().unwrap_or(installed);
        let bundle = match &info.id {
            bitdepth_plugins::PluginId::Bundle(p) | bitdepth_plugins::PluginId::Vst3Class(p, _) => {
                Some(p.clone())
            }
            _ => None,
        };
        let buses = (ins.stereo_outputs > 1).then(|| usize::from(ins.stereo_outputs));
        let (mut processor, control) = if let (Some((ara, track)), Some(bundle)) = (ara, bundle) {
            let (uid, plugin) = (ins.uid, ins.plugin.as_str());
            let mut hook = |b: stave_host::plugin::ara::AraBinding<'_>| {
                ara.bind(b, uid, track, plugin, &bundle)
            };
            Loaded::open_ara(info, sample_rate, max_block, buses, &mut hook)?
        } else if ins.stereo_outputs > 1 {
            Loaded::open_stereo_outputs(
                info,
                sample_rate,
                max_block,
                usize::from(ins.stereo_outputs),
            )?
        } else {
            Loaded::open(info, sample_rate, max_block)?
        };
        // A lane per parameter, so any of them can be automated later.
        let n = control.params().len().min(AUTOMATABLE);
        let mut lanes = Vec::with_capacity(n);
        for i in 0..n {
            let (w, r) = Lane::new(crate::automation::MAX_POINTS);
            processor.automate(i as u32, r)?;
            lanes.push(w);
        }
        let labels = Arc::new(Labels {
            output_buses: control.stereo_output_buses().to_vec(),
            params: control
                .params()
                .iter()
                .take(n)
                .map(|p| p.name.clone())
                .collect(),
            param_ids: control.params().iter().take(n).map(|p| p.id.0).collect(),
            visible_params: control
                .params()
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.flags.hidden)
                .map(|(i, _)| i as u32)
                .collect(),
            presets: control.presets().to_vec(),
        });
        let mut plugin = Plugin {
            stereo_outputs: ins.stereo_outputs,
            control,
            lanes,
            labels,
            notes: None,
        };
        plugin.restore(ins)?;
        // The plugin was activated before its state arrived; activate it again
        // so what it fixes at activation follows the restored state (Delta's
        // engine mode: its latency stayed PRECISE's 1023 in FAST).
        // SAFETY: the processor was just opened and is not in the engine yet.
        unsafe { plugin.control.reactivate() }?;
        Ok((processor, plugin))
    }

    /// Hand each MIDI track's notes and expression to its instrument (see
    /// [`timed`]). An instrument goes MPE (if it takes only MIDI 1.0)
    /// when its part has per-note expression or, with `live_mpe`, when a
    /// connected controller plays MPE.
    pub fn publish_notes(
        &mut self,
        tracks: &[Track],
        tempo: f64,
        sample_rate: f64,
        live_mpe: bool,
    ) {
        for t in tracks.iter().filter(|t| t.kind == Kind::Midi) {
            let Some((ins, p)) = t
                .inserts
                .first()
                .and_then(|i| Some((i, self.plugin_mut(i.uid)?)))
            else {
                continue;
            };
            let Some(w) = p.notes.as_mut() else {
                continue;
            };
            let (notes, expression, moves) = timed(t, tempo, sample_rate);
            // MPE only for a part that has per-note expression: a plain
            // part keeps every note on channel 1, as a GM synth expects.
            let expressive = notes.iter().any(|n| n.id != bitdepth_engine::event::NO_ID);
            w.publish(notes, expression, moves);
            p.control
                .set_mpe((expressive || live_mpe).then_some(ins.mpe_bend));
        }
    }

    /// Every loaded insert's labels.
    pub fn labels(&self) -> Arc<AllLabels> {
        self.labels.clone()
    }

    /// What insert `uid`'s own editor opens from.
    pub fn editor_owner(&self, uid: u32) -> Option<EditorOwner> {
        self.plugin(uid)?.control.editor_owner()
    }

    /// Hand each plugin parameter's envelope to its lane (a lane with no
    /// envelope, or an overridden one, stands aside).
    pub fn publish(&mut self, tracks: &[Track]) {
        for t in tracks {
            for ins in &t.inserts {
                let Some(p) = self.plugin_mut(ins.uid) else {
                    continue;
                };
                for (i, w) in p.lanes.iter_mut().enumerate() {
                    let param = crate::automation::Param::Plugin {
                        insert: ins.uid,
                        index: i as u32,
                    };
                    match t.envelope(param) {
                        Some(e) => {
                            // Envelopes are tidied and capped on every edit, so publish cannot refuse them.
                            let _ = w.publish(&e.engine_points());
                            w.set_active(e.plays());
                        }
                        None => w.set_active(false),
                    }
                }
            }
        }
    }

    /// Each loaded insert's per-note expression it could not send to its
    /// plugin (no per-note input and no MIDI, or a kind MPE cannot
    /// carry), by uid; inserts with none are left out.
    pub fn uncarried(&self) -> HashMap<u32, u64> {
        self.slots
            .iter()
            .filter_map(|(uid, slot)| match slot {
                Slot::Loaded(p) => Some((*uid, p.control.uncarried_note_expression())),
                Slot::Failed { .. } => None,
            })
            .filter(|(_, n)| *n > 0)
            .collect()
    }

    /// Pass editor edits to the audio, and report whether any plugin's
    /// latency changed (the graph must be rebuilt).
    pub fn poll(&mut self) -> bool {
        self.retire();
        self.ara.tick(self.lingering.is_empty());
        // Every plugin is polled (no short-circuit): each one's edits must reach the audio.
        let mut changed = false;
        for p in self.plugins_mut() {
            changed |= p.control.poll().latency_changed;
        }
        changed
    }
}

/// Move each insert's waiting automation onto its track, for the
/// parameters its now-loaded plugin lists (see
/// [`crate::session::Track::place_automation`]); UI thread, beside the
/// restore of its values. Tracks with nothing to place are left shared.
/// True if any moved.
pub fn place_automation(tracks: &mut crate::session::Tracks, labels: &AllLabels) -> bool {
    let due = |t: &Track| {
        t.inserts.iter().any(|i| {
            labels
                .get(&i.uid)
                .is_some_and(|l| l.param_ids.iter().any(|id| i.automation.contains_key(id)))
        })
    };
    if !tracks.iter().any(due) {
        return false;
    }
    let mut placed = false;
    for t in tracks.iter_mut().filter(|t| due(t)) {
        let uids: Vec<u32> = t.inserts.iter().map(|i| i.uid).collect();
        for uid in uids {
            if let Some(l) = labels.get(&uid) {
                placed |= t.place_automation(uid, &l.param_ids);
            }
        }
    }
    placed
}

/// A MIDI track's notes, expression and per-note expression in song
/// frames at `tempo` and `sample_rate`.
pub type Part = (Vec<Timed>, Vec<TimedExpr>, Vec<TimedNoteExpr>);

/// A MIDI track's notes and expression in song frames at `tempo` and
/// `sample_rate`. A clip plays the notes and expression in its window of
/// its source (both are in beats from the source's start; `offset` skips
/// in), cut at its end; a sustain pedal still down there lifts there. A
/// note with per-note expression gets an id (see [`note_id`]) and its
/// curves' moves (see [`crate::note_expr::timed`]), one at most every
/// millisecond along a ramp.
pub fn timed(t: &Track, tempo: f64, sample_rate: f64) -> Part {
    let per_beat = 60.0 / tempo * sample_rate;
    let frames = |beat: f64| (beat * per_beat).max(0.0).round() as u64;
    let step = (sample_rate / 1000.0).round().max(1.0) as u64;
    let (mut notes, mut expression, mut moves) = (Vec::new(), Vec::new(), Vec::new());
    let mut ids = std::collections::HashSet::new();
    for c in &t.clips {
        for (at, len, n) in c.played(tempo) {
            let (on, off) = (frames(at), frames(at + len));
            if off <= on {
                continue;
            }
            let id = if n.expressive() {
                note_id(on, n.key, &mut ids)
            } else {
                bitdepth_engine::event::NO_ID
            };
            notes.push(Timed {
                tuning: n.tuning,
                id,
                ..Timed::new(on, off, n.key, n.velocity)
            });
            for curve in &n.expression {
                crate::note_expr::timed(curve, (on, off, id, n.key), per_beat, step, &mut moves);
            }
        }
        for (at, x) in c.played_expression(tempo) {
            expression.push(TimedExpr {
                at: frames(at),
                kind: x.kind.event(x.value),
            });
        }
        if c.held_at_end(tempo) {
            expression.push(TimedExpr {
                at: frames(c.end(tempo)),
                kind: ExprKind::SUSTAIN.event(0.0),
            });
        }
    }
    (notes, expression, moves)
}

/// A played note's id: a hash of its start frame and key, so the same
/// note keeps its id when the part is rebuilt around it (a note sounding
/// across an edit still finds its note-off), the next free one when two
/// notes share both. Ids are below 2^30: live input's are above.
pub fn note_id(on: u64, key: u8, taken: &mut std::collections::HashSet<i32>) -> i32 {
    let mut z = (on << 8 | u64::from(key)).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let mut id = ((z ^ (z >> 31)) & 0x3FFF_FFFF) as i32;
    while !taken.insert(id) {
        id = (id + 1) & 0x3FFF_FFFF;
    }
    id
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::session::{Clip, Expr, Note};
    use bitdepth_engine::{InlinePool, ProcessContext, Transport};

    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 256;

    /// A MIDI track with one 8-beat clip (4 s at 120 BPM): middle C for a quarter beat at 120
    /// BPM (0.125 s), with `expression`.
    fn track(expression: Vec<Expr>) -> Track {
        let mut t = Track::new(1, Kind::Midi, "Keys".into());
        let note = Note {
            beat: 0.0,
            len: 0.25,
            key: 60,
            velocity: 0.9,
            ..Default::default()
        };
        t.clips = vec![Clip {
            id: 1,
            name: String::new(),
            file: String::new(),
            start: 0.0,
            offset: 0.0,
            length: 8.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: vec![note].into(),
            expression,
            transpose: 0,
            detune: 0,
        }]
        .into();
        t
    }

    /// Play `t` through Apple's DLSMusicDevice as the DAW does (the
    /// sequencer around the insert); the left channel of 1.5 s.
    fn play(t: &Track) -> Option<Vec<f32>> {
        let c = stave_host::au::components()
            .into_iter()
            .find(|c| c.name == "DLSMusicDevice")?;
        let info = PluginInfo {
            id: bitdepth_plugins::PluginId::AudioUnit(c.codes),
            name: c.name,
            vendor: c.manufacturer,
            format: bitdepth_plugins::Format::AudioUnit,
            kind: bitdepth_plugins::Kind::Instrument,
        };
        let (insert, control) = Loaded::open(&info, RATE, BLOCK).ok()?;
        let (mut seq, mut w) = Sequenced::new(Box::new(insert));
        seq.prepare(RATE, BLOCK);
        let (notes, expression, moves) = timed(t, 120.0, RATE);
        w.publish(notes, expression, moves);
        let blocks = (1.5 * RATE) as usize / BLOCK;
        let (mut left, mut right) = (vec![0.0f32; blocks * BLOCK], vec![0.0f32; BLOCK]);
        for b in 0..blocks {
            let mut outputs: [&mut [f32]; 2] = [&mut left[b * BLOCK..(b + 1) * BLOCK], &mut right];
            let transport = Transport {
                playing: true,
                position: (b * BLOCK) as u64,
                ..Transport::default()
            };
            let mut cx = ProcessContext {
                inputs: &[],
                outputs: &mut outputs,
                frames: BLOCK,
                events: &[],
                transport,
                harmony: None,
                pool: &InlinePool,
            };
            seq.process(&mut cx);
        }
        drop(seq);
        drop(control);
        Some(left)
    }

    #[test]
    fn a_recorded_sustain_pedal_holds_notes_on_playback() {
        let pedal = |beat, value| Expr {
            beat,
            kind: ExprKind::SUSTAIN,
            value,
        };
        let (Some(dry), Some(held)) = (
            play(&track(vec![])),
            play(&track(vec![pedal(0.0, 1.0), pedal(3.0, 0.0)])),
        ) else {
            eprintln!("DLSMusicDevice not available: skipped");
            return;
        };
        let energy =
            |x: &[f32]| x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
        // From 0.6 s: well past the note's end at 0.125 s, before the pedal lifts at 1.5 s.
        let tail = |x: &[f32]| energy(&x[(0.6 * RATE) as usize..]);
        assert!(energy(&dry[..6000]) > 1e-6, "the note sounds");
        assert!(
            tail(&held) > 10.0 * tail(&dry),
            "pedal {:.3e} vs none {:.3e}",
            tail(&held),
            tail(&dry)
        );
    }

    #[test]
    fn a_pedal_down_at_the_clip_end_lifts_there() {
        let t = track(vec![Expr {
            beat: 1.0,
            kind: ExprKind::SUSTAIN,
            value: 1.0,
        }]);
        let (_, expression, _) = timed(&t, 120.0, RATE);
        let lift = TimedExpr {
            at: 192_000,
            kind: ExprKind::SUSTAIN.event(0.0),
        };
        assert_eq!(expression.last(), Some(&lift), "the clip is 4 s long");
    }
}
