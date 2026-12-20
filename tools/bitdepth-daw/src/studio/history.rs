//! Undo and redo. Before every change the studio records the session as
//! it was (tracks with their clips, mixer and automation; tempo, meter,
//! loop and main level). Changes that share a gesture key within a moment
//! of each other — one fader drag, one breakpoint drag — are one step.
//! Undo puts a recorded session back and brings the engine in line.

use std::time::Duration;

use crate::Instant;

use super::{Shared, Studio};
use crate::session::{Session, Transport};

/// Steps kept.
const DEPTH: usize = 200;
/// Edits with the same key closer together than this are one step.
const GESTURE: Duration = Duration::from_millis(1500);

/// How an undo/redo step restores plugin controls and routing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum RestorePolicy {
    /// Diff plugin state and values normally.
    #[default]
    Standard,
    /// Only replay parameter values (knob/automation edits must not rewind opaque blobs).
    ValuesOnly,
    /// Scene recall: restore full state whenever opaque state OR values differ.
    SceneRecall,
    /// Multi-output layout change: renegotiate plugin buses before restoring state.
    OutputLayout,
}

struct Step {
    label: &'static str,
    policy: RestorePolicy,
    key: Option<u64>,
    at: Instant,
    state: Session,
}

#[derive(Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo from the API thread restores controls on the next main-thread rebuild.
    restore_inserts: std::collections::HashMap<u32, bool>,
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
    /// Record the session as it is now, before a change called `label`.
    /// A change with the same `key` as the last one, moments later, joins
    /// that step instead.
    pub(super) fn checkpoint(&mut self, label: &'static str, key: Option<u64>) {
        self.checkpoint_with(label, key, RestorePolicy::Standard);
    }

    pub(super) fn checkpoint_with(
        &mut self,
        label: &'static str,
        key: Option<u64>,
        policy: RestorePolicy,
    ) {
        if let (Some(k), Some(last)) = (key, self.history.undo.last_mut()) {
            if last.key == Some(k) && last.at.elapsed() < GESTURE {
                last.at = Instant::now();
                self.trace_step("~");
                return;
            }
        }
        self.trace_step(label);
        let state = self.session.clone();
        let h = &mut self.history;
        h.redo.clear();
        h.undo.push(Step {
            label,
            policy,
            key,
            at: Instant::now(),
            state,
        });
        if h.undo.len() > DEPTH {
            h.undo.remove(0);
        }
    }

    /// Put `state` back: the session, then the engine (graph, faders,
    /// automation, tempo, metronome, loop) and the file.
    fn restore(&mut self, state: Session, policy: RestorePolicy) {
        // The start marker is where you are, not part of the edit.
        let start = self.session.transport.start;
        for next in state.tracks.iter().flat_map(|t| &t.inserts) {
            let prior = self
                .session
                .tracks
                .iter()
                .flat_map(|t| &t.inserts)
                .find(|i| i.uid == next.uid);
            let Some(prior) = prior.filter(|i| i.plugin == next.plugin) else {
                continue;
            };
            // Knob undo follows the same block-boundary path as a live touch.
            // Reloading an older opaque blob here would rewind unrelated controls.
            let values_changed = prior.values != next.values;
            let full = match policy {
                RestorePolicy::ValuesOnly => false,
                RestorePolicy::SceneRecall => prior.state != next.state || values_changed,
                RestorePolicy::Standard | RestorePolicy::OutputLayout => prior.state != next.state,
            };
            if full || values_changed {
                *self.history.restore_inserts.entry(next.uid).or_default() |= full;
            }
        }
        // Nor are the controller's knobs: mapping one is not a step, so a
        // step taken before a mapping must not take the mapping away.
        let knobs = std::mem::take(&mut self.session.knobs);
        self.session = Session {
            transport: Transport {
                start,
                ..state.transport
            },
            knobs,
            ..state
        };
        if self
            .selected
            .is_some_and(|id| !self.session.tracks.iter().any(|t| t.id == id))
        {
            self.selected = self.session.tracks.first().map(|t| t.id);
        }
        self.load_media();
        self.sync_transport();
        self.rebuild();
        self.push_faders();
        self.publish();
        self.save();
    }

    pub(super) fn restore_insert_states(&mut self) {
        if self.history.restore_inserts.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else {
            return;
        };
        for (uid, full) in self.history.restore_inserts.drain() {
            let Some(ins) = self
                .session
                .tracks
                .iter()
                .flat_map(|t| &t.inserts)
                .find(|i| i.uid == uid)
            else {
                continue;
            };
            if let Some(p) = host
                .plugin_mut(uid)
                .filter(|p| p.stereo_outputs == ins.stereo_outputs)
            {
                let result = if full {
                    p.restore(ins)
                } else {
                    p.restore_values(ins)
                };
                if let Err(e) = result {
                    self.notices.fail(
                        super::notice::Domain::Plugin,
                        format!("Could not restore {}: {e}", ins.name),
                    );
                }
            }
        }
    }

    pub(super) fn next_step(&self, back: bool) -> Option<(&'static str, RestorePolicy)> {
        let step = if back {
            self.history.undo.last()
        } else {
            self.history.redo.last()
        }?;
        Some((step.label, step.policy))
    }

    pub(super) fn step(&mut self, back: bool) -> Option<&'static str> {
        let step = if back {
            self.history.undo.pop()
        } else {
            self.history.redo.pop()
        }?;
        let label = step.label;
        let policy = step.policy;
        if policy == RestorePolicy::OutputLayout {
            if let Err(e) = self.submit_output_layout(&step.state.tracks) {
                self.notices.fail(super::notice::Domain::Edit, e);
                if back {
                    self.history.undo.push(step);
                } else {
                    self.history.redo.push(step);
                }
                return None;
            }
        }
        let now = Step {
            label,
            policy,
            key: None,
            at: Instant::now(),
            state: self.session.clone(),
        };
        if back {
            self.history.redo.push(now)
        } else {
            self.history.undo.push(now)
        }
        self.restore(step.state, policy);
        Some(label)
    }
}

fn step(st: &Shared, back: bool) -> Option<&'static str> {
    let mut s = super::lock(st);
    if s.activity.blocks_edit() {
        return None;
    }
    let (label, policy) = s.next_step(back)?;
    if policy != RestorePolicy::OutputLayout || s.plugins.get().is_some() {
        return s.step(back);
    }
    let dir = s.dir.clone();
    drop(s);
    super::request(st, super::Op::RoutingHistory { dir, back, label })
        .ok()
        .map(|_| label)
}

/// Undo the last change; returns what it was.
pub fn undo(st: &Shared) -> Option<&'static str> {
    step(st, true)
}

/// Redo the last undone change.
pub fn redo(st: &Shared) -> Option<&'static str> {
    step(st, false)
}

#[cfg(test)]
mod tests {
    use crate::session::{Kind, Knob, Track};
    use crate::studio::{knobs, redo, rename, set_knob_ranged, snapshot, test_shared, undo};

    #[test]
    fn undo_and_redo_keep_a_knob_mapped_since_the_step() {
        let st = test_shared(vec![Track::new(1, Kind::Audio, "Gtr".into())]);
        rename(&st, 1, "Bass").unwrap();
        let knob = Knob {
            cc: 20,
            uid: 1,
            index: 0,
            fader: true,
            lo: 0,
            hi: 1000,
        };
        set_knob_ranged(&st, 20, Some(knob)).unwrap();
        assert!(undo(&st).is_some());
        assert_eq!(snapshot(&st).tracks[0].name, "Gtr");
        assert_eq!(knobs(&st), [knob], "mapping a knob is not an undo step");
        assert!(redo(&st).is_some());
        assert_eq!(snapshot(&st).tracks[0].name, "Bass");
        assert_eq!(knobs(&st), [knob]);
    }
}
