//! Undo and redo. Before every change the studio records the session as
//! it was (tracks with their clips, mixer and automation; tempo, meter,
//! loop and main level). Changes that share a gesture key within a moment
//! of each other — one fader drag, one breakpoint drag — are one step.
//! Undo puts a recorded session back and brings the engine in line.

use std::time::{Duration, Instant};

use super::{Shared, Studio};
use crate::session::{Track, Transport};

/// Steps kept.
const DEPTH: usize = 200;
/// Edits with the same key closer together than this are one step.
const GESTURE: Duration = Duration::from_millis(1500);

/// Everything an undo step restores.
#[derive(Clone)]
pub struct State {
    tracks: Vec<Track>,
    transport: Transport,
    main_db: f32,
    next: u32,
    next_clip: u32,
}

struct Step {
    label: &'static str,
    key: Option<u64>,
    at: Instant,
    state: State,
}

#[derive(Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
}

impl History {
    pub fn can_undo(&self) -> Option<&'static str> {
        self.undo.last().map(|s| s.label)
    }
    pub fn can_redo(&self) -> Option<&'static str> {
        self.redo.last().map(|s| s.label)
    }
}

/// A gesture key from anything hashable (a track and parameter, a clip…).
pub fn key(parts: impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(parts)
}

impl Studio {
    fn state(&self) -> State {
        State { tracks: self.tracks.clone(), transport: self.transport.clone(), main_db: self.main_db, next: self.next, next_clip: self.next_clip }
    }

    /// Record the session as it is now, before a change called `label`.
    /// A change with the same `key` as the last one, moments later, joins
    /// that step instead.
    pub(super) fn checkpoint(&mut self, label: &'static str, key: Option<u64>) {
        if let (Some(k), Some(last)) = (key, self.history.undo.last_mut()) {
            if last.key == Some(k) && last.at.elapsed() < GESTURE {
                last.at = Instant::now();
                return;
            }
        }
        let state = self.state();
        let h = &mut self.history;
        h.redo.clear();
        h.undo.push(Step { label, key, at: Instant::now(), state });
        if h.undo.len() > DEPTH {
            h.undo.remove(0);
        }
    }

    /// Put `state` back: the session, then the engine (graph, faders,
    /// automation, tempo, metronome, loop) and the file.
    fn restore(&mut self, state: State) {
        // The start marker is where you are, not part of the edit.
        let start = self.transport.start;
        self.tracks = state.tracks;
        self.transport = Transport { start, ..state.transport };
        self.main_db = state.main_db;
        self.next = state.next;
        self.next_clip = state.next_clip;
        if self.selected.is_some_and(|id| !self.tracks.iter().any(|t| t.id == id)) {
            self.selected = self.tracks.first().map(|t| t.id);
        }
        self.load_media();
        self.sync_transport();
        self.rebuild();
        self.push_faders();
        self.save();
    }

    fn step(&mut self, back: bool) -> Option<&'static str> {
        let step = if back { self.history.undo.pop() } else { self.history.redo.pop() }?;
        let label = step.label;
        let now = Step { label, key: None, at: Instant::now(), state: self.state() };
        if back { self.history.redo.push(now) } else { self.history.undo.push(now) }
        self.restore(step.state);
        Some(label)
    }
}

/// Undo the last change; returns what it was.
pub fn undo(st: &Shared) -> Option<&'static str> {
    let mut s = crate::studio::lock(st);
    if s.busy == "recording" {
        return None;
    }
    s.step(true)
}

/// Redo the last undone change.
pub fn redo(st: &Shared) -> Option<&'static str> {
    let mut s = crate::studio::lock(st);
    if s.busy == "recording" {
        return None;
    }
    s.step(false)
}
