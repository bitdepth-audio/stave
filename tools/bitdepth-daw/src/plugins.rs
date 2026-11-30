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
use std::sync::Arc;
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use bitdepth_engine::automation::{Lane, LaneWriter};
use bitdepth_engine::Processor;
use bitdepth_plugins::{EditorOwner, Insert as Loaded, InsertControl, PluginInfo};

use crate::processors::{NotesWriter, Sequenced, Timed, TimedExpr};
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
        MainThread { owner: thread::current().id(), value }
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
    pub params: Vec<String>,
    pub presets: Vec<String>,
}

/// Every loaded insert's labels, by uid (shared, cheap to copy per frame).
pub type AllLabels = HashMap<u32, Arc<Labels>>;

/// One loaded insert: its control, its parameters' lane writers, its labels.
pub struct Plugin {
    pub control: InsertControl,
    pub lanes: Vec<LaneWriter>,
    pub labels: Arc<Labels>,
    /// A MIDI track's instrument (its first plugin) plays the track's notes.
    pub notes: Option<NotesWriter>,
}

pub struct PluginHost {
    pub loaded: HashMap<u32, Plugin>,
    /// Removed plugins, kept until their processors are surely retired.
    lingering: Vec<(Instant, Plugin)>,
    /// Plugins that crashed the app while loading (not loaded again).
    pub blocked: crate::safe_mode::Blocklist,
    /// Inserts whose plugin failed to open (not installed, say), by uid,
    /// with the plugin they named: reported once, not retried on every
    /// rebuild, until the insert goes (or another project opens).
    failed: HashMap<u32, String>,
}

impl PluginHost {
    pub fn new() -> Self {
        PluginHost { loaded: HashMap::new(), lingering: Vec::new(), blocked: crate::safe_mode::Blocklist::load(), failed: HashMap::new() }
    }

    /// Open every insert the session has that is not loaded (restoring its
    /// state), and let go of the ones it no longer has. Returns the new
    /// processors, by insert uid, for the next graph build.
    pub fn sync(&mut self, tracks: &[Track], catalog: &[PluginInfo], sample_rate: f64, max_block: usize, errors: &mut Vec<String>) -> HashMap<u32, Box<dyn Processor>> {
        let want: Vec<&Insert> = tracks.iter().flat_map(|t| t.inserts.iter()).collect();
        let instruments: Vec<u32> = tracks.iter().filter(|t| t.kind == Kind::Midi).filter_map(|t| t.inserts.first()).map(|i| i.uid).collect();
        let keep: Vec<u32> = want.iter().map(|i| i.uid).collect();
        for uid in self.loaded.keys().copied().filter(|u| !keep.contains(u)).collect::<Vec<_>>() {
            if let Some(p) = self.loaded.remove(&uid) {
                self.lingering.push((Instant::now(), p));
            }
        }
        self.lingering.retain(|(at, _)| at.elapsed() < LINGER);
        self.failed.retain(|uid, plugin| want.iter().any(|i| i.uid == *uid && i.plugin == *plugin));
        let mut fresh = HashMap::new();
        for ins in want {
            if self.loaded.contains_key(&ins.uid) || self.failed.contains_key(&ins.uid) || self.blocked.blocked(&ins.plugin) {
                continue;
            }
            match crate::safe_mode::guarded(&ins.plugin, || Self::open(ins, catalog, sample_rate, max_block)) {
                Ok((processor, mut plugin)) => {
                    let processor: Box<dyn Processor> = if instruments.contains(&ins.uid) {
                        let (seq, notes) = Sequenced::new(Box::new(processor));
                        plugin.notes = Some(notes);
                        Box::new(seq)
                    } else {
                        Box::new(processor)
                    };
                    self.loaded.insert(ins.uid, plugin);
                    fresh.insert(ins.uid, processor);
                }
                Err(e) => {
                    self.failed.insert(ins.uid, ins.plugin.clone());
                    errors.push(format!("{}: {e}", ins.name));
                }
            }
        }
        fresh
    }

    fn open(ins: &Insert, catalog: &[PluginInfo], sample_rate: f64, max_block: usize) -> Result<(bitdepth_plugins::InsertProcessor, Plugin), String> {
        let info = catalog.iter().find(|p| p.id.to_string() == ins.plugin).ok_or("not installed on this Mac")?;
        let (mut processor, mut control) = Loaded::open(info, sample_rate, max_block)?;
        if !ins.state.is_empty() {
            control.load_state(&ins.state)?;
        }
        // A lane per parameter, so any of them can be automated later.
        let n = control.params().len().min(AUTOMATABLE);
        let mut lanes = Vec::with_capacity(n);
        for i in 0..n {
            let (w, r) = Lane::new(crate::automation::MAX_POINTS);
            processor.automate(i as u32, r)?;
            lanes.push(w);
        }
        let labels = Arc::new(Labels { params: control.params().iter().take(n).map(|p| p.name.clone()).collect(), presets: control.presets().to_vec() });
        Ok((processor, Plugin { control, lanes, labels, notes: None }))
    }

    /// Hand each MIDI track's notes and expression to its instrument (see
    /// [`timed`]).
    pub fn publish_notes(&mut self, tracks: &[Track], tempo: f64, sample_rate: f64) {
        for t in tracks.iter().filter(|t| t.kind == Kind::Midi) {
            let Some(w) = t.inserts.first().and_then(|i| self.loaded.get_mut(&i.uid)).and_then(|p| p.notes.as_mut()) else { continue };
            let (notes, expression) = timed(t, tempo, sample_rate);
            w.publish(notes, expression);
        }
    }

    /// Every loaded insert's labels.
    pub fn labels(&self) -> AllLabels {
        self.loaded.iter().map(|(uid, p)| (*uid, p.labels.clone())).collect()
    }

    /// What insert `uid`'s own editor opens from.
    pub fn editor_owner(&self, uid: u32) -> Option<EditorOwner> {
        self.loaded.get(&uid)?.control.editor_owner()
    }

    /// Each insert's current state, by uid (for saving).
    pub fn states(&mut self) -> HashMap<u32, Vec<u8>> {
        self.loaded.iter_mut().filter_map(|(uid, p)| p.control.save_state().ok().map(|s| (*uid, s))).collect()
    }

    /// Hand each plugin parameter's envelope to its lane (a lane with no
    /// envelope, or an overridden one, stands aside).
    pub fn publish(&mut self, tracks: &[Track]) {
        for t in tracks {
            for ins in &t.inserts {
                let Some(p) = self.loaded.get_mut(&ins.uid) else { continue };
                for (i, w) in p.lanes.iter_mut().enumerate() {
                    let param = crate::automation::Param::Plugin { insert: ins.uid, index: i as u32 };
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

    /// Pass editor edits to the audio, and report whether any plugin's
    /// latency changed (the graph must be rebuilt).
    pub fn poll(&mut self) -> bool {
        // Every plugin is polled (no short-circuit): each one's edits must reach the audio.
        let mut changed = false;
        for p in self.loaded.values_mut() {
            changed |= p.control.poll().latency_changed;
        }
        changed
    }
}

/// A MIDI track's notes and expression in song frames at `tempo` and
/// `sample_rate`. A clip plays the notes and expression in its window of
/// its source (both are in beats from the source's start; `offset` skips
/// in), cut at its end; a sustain pedal still down there lifts there.
pub fn timed(t: &Track, tempo: f64, sample_rate: f64) -> (Vec<Timed>, Vec<TimedExpr>) {
    let frames = |beat: f64| (beat * 60.0 / tempo * sample_rate).max(0.0).round() as u64;
    let (mut notes, mut expression) = (Vec::new(), Vec::new());
    for c in &t.clips {
        // Notes sit in the clip's source; the clip shows `[skip, skip + span)` of it.
        let (span, skip) = (c.span(tempo), c.skip(tempo));
        for n in c.notes.iter().filter(|n| n.beat >= skip && n.beat < skip + span && n.len > 0.0) {
            let at = c.start + n.beat - skip;
            let (on, off) = (frames(at), frames(at + n.len.min(skip + span - n.beat)));
            if off > on {
                notes.push(Timed { on, off, key: n.key, velocity: n.velocity });
            }
        }
        for x in c.expression.iter().filter(|x| x.beat >= skip && x.beat < skip + span) {
            expression.push(TimedExpr { at: frames(c.start + x.beat - skip), kind: x.kind.event(x.value) });
        }
        if c.sustained(skip + span).last().is_some_and(|(_, to)| *to >= skip + span) {
            expression.push(TimedExpr { at: frames(c.start + span), kind: ExprKind::SUSTAIN.event(0.0) });
        }
    }
    (notes, expression)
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
        let note = Note { beat: 0.0, len: 0.25, key: 60, velocity: 0.9 };
        t.clips = vec![Clip { id: 1, name: String::new(), file: String::new(), start: 0.0, offset: 0.0, length: 8.0, fade_in: 0.0, fade_out: 0.0, notes: vec![note], expression }];
        t
    }

    /// Play `t` through Apple's DLSMusicDevice as the DAW does (the
    /// sequencer around the insert); the left channel of 1.5 s.
    fn play(t: &Track) -> Option<Vec<f32>> {
        let c = stave_host::au::components().into_iter().find(|c| c.name == "DLSMusicDevice")?;
        let info = PluginInfo { id: bitdepth_plugins::PluginId::AudioUnit(c.codes), name: c.name, vendor: c.manufacturer, format: bitdepth_plugins::Format::AudioUnit, kind: bitdepth_plugins::Kind::Instrument };
        let (insert, control) = Loaded::open(&info, RATE, BLOCK).ok()?;
        let (mut seq, mut w) = Sequenced::new(Box::new(insert));
        seq.prepare(RATE, BLOCK);
        let (notes, expression) = timed(t, 120.0, RATE);
        w.publish(notes, expression);
        let blocks = (1.5 * RATE) as usize / BLOCK;
        let (mut left, mut right) = (vec![0.0f32; blocks * BLOCK], vec![0.0f32; BLOCK]);
        for b in 0..blocks {
            let mut outputs: [&mut [f32]; 2] = [&mut left[b * BLOCK..(b + 1) * BLOCK], &mut right];
            let transport = Transport { playing: true, position: (b * BLOCK) as u64, ..Transport::default() };
            let mut cx = ProcessContext { inputs: &[], outputs: &mut outputs, frames: BLOCK, events: &[], transport, pool: &InlinePool };
            seq.process(&mut cx);
        }
        drop(seq);
        drop(control);
        Some(left)
    }

    #[test]
    fn a_recorded_sustain_pedal_holds_notes_on_playback() {
        let pedal = |beat, value| Expr { beat, kind: ExprKind::SUSTAIN, value };
        let (Some(dry), Some(held)) = (play(&track(vec![])), play(&track(vec![pedal(0.0, 1.0), pedal(3.0, 0.0)]))) else {
            eprintln!("DLSMusicDevice not available: skipped");
            return;
        };
        let energy = |x: &[f32]| x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
        // From 0.6 s: well past the note's end at 0.125 s, before the pedal lifts at 1.5 s.
        let tail = |x: &[f32]| energy(&x[(0.6 * RATE) as usize..]);
        assert!(energy(&dry[..6000]) > 1e-6, "the note sounds");
        assert!(tail(&held) > 10.0 * tail(&dry), "pedal {:.3e} vs none {:.3e}", tail(&held), tail(&dry));
    }

    #[test]
    fn a_pedal_down_at_the_clip_end_lifts_there() {
        let t = track(vec![Expr { beat: 1.0, kind: ExprKind::SUSTAIN, value: 1.0 }]);
        let (_, expression) = timed(&t, 120.0, RATE);
        let lift = TimedExpr { at: 192_000, kind: ExprKind::SUSTAIN.event(0.0) };
        assert_eq!(expression.last(), Some(&lift), "the clip is 4 s long");
    }
}
