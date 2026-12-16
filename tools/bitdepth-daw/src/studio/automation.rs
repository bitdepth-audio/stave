//! Automation from the studio's side: a control moving (written into its
//! envelope while armed and playing, else a manual change that overrides
//! the automation, as in Ableton), envelope edits from the lanes,
//! re-enabling, and which lanes each track shows.

use super::{Shared, Studio};
use crate::automation::{Bp, Param};
use crate::plugins::AllLabels;
use crate::session::Track;

/// A parameter being written while it is touched (Touch mode): where the
/// write began, the envelope as it was, and the breakpoints written.
pub struct Touch {
    track: u32,
    param: Param,
    start: f64,
    before: Vec<Bp>,
    written: Vec<Bp>,
    /// Moved since the last frame (a touch that stops moving is released).
    alive: bool,
}

/// Finest spacing of written breakpoints, beats (a 1/128 note).
const WRITE_GRID: f64 = 1.0 / 32.0;
/// How far thinned written automation may stray from what was played (of 0…1).
const SIMPLIFY: f32 = 0.004;
/// How long a released touch takes to glide back to the envelope, seconds.
const GLIDE_BACK: f64 = 0.25;

/// The parameters `t` can automate: volume and pan,
/// a send into each later return, and its plugins' parameters.
pub fn choices(t: &Track, tracks: &[Track], plugins: &AllLabels) -> Vec<Param> {
    let returns: Vec<u32> = tracks
        .iter()
        .filter(|r| r.is_return())
        .map(|r| r.id)
        .collect();
    let own = returns.iter().position(|r| *r == t.id);
    let sends = returns
        .iter()
        .skip(own.map_or(0, |i| i + 1))
        .map(|r| Param::Send(*r));
    let params = t.inserts.iter().flat_map(|i| {
        let n = plugins.get(&i.uid).map_or(0, |l| l.params.len());
        (0..n as u32).map(move |index| Param::Plugin {
            insert: i.uid,
            index,
        })
    });
    [Param::Volume, Param::Pan]
        .into_iter()
        .chain(sends)
        .chain(params)
        .collect()
}

impl Studio {
    fn track_mut(&mut self, id: u32) -> Option<&mut Track> {
        self.session.tracks.iter_mut().find(|t| t.id == id)
    }

    /// Hand the envelopes to the engine, plugin parameters' included.
    pub(super) fn publish(&mut self) {
        // An envelope drawn on a send that was off: its node first.
        self.wire_sends();
        self.trace_engine("lanes");
        let tracks = &self.session.tracks;
        if let Some(rig) = self.rig.as_mut() {
            rig.publish(tracks);
        }
        match self.plugins.get() {
            Some(host) => {
                host.publish(tracks);
                self.dirty.clear(super::DirtyFlags::LANES);
            }
            // The plugins live on the main thread: an edit from the API or
            // MIDI thread could not reach their lanes, and they stayed empty
            // (plugin automation never played). The main thread's poll
            // publishes them.
            None => self.dirty.mark(super::DirtyFlags::LANES),
        }
    }

    /// Write `norm` at the playhead into `param`'s envelope, replacing what
    /// was there since this touch began.
    pub(super) fn write(&mut self, track: u32, param: Param, norm: f32) {
        let beat = self.beat();
        let i = match self
            .touches
            .iter()
            .position(|w| w.track == track && w.param == param)
        {
            Some(i) => i,
            None => {
                self.checkpoint_with(
                    "Record automation",
                    None,
                    super::history::RestorePolicy::ValuesOnly,
                );
                let before = self
                    .session
                    .tracks
                    .iter()
                    .find(|t| t.id == track)
                    .and_then(|t| t.envelope(param))
                    .map(|e| e.points.clone())
                    .unwrap_or_default();
                self.touches.push(Touch {
                    track,
                    param,
                    start: beat,
                    before,
                    written: Vec::new(),
                    alive: true,
                });
                self.touches.len() - 1
            }
        };
        let w = &mut self.touches[i];
        w.alive = true;
        match w.written.last_mut() {
            Some(last) if beat - last.beat < WRITE_GRID => last.value = norm,
            _ => w.written.push(Bp {
                beat,
                value: norm,
                curve: 0.0,
            }),
        }
        let (start, mut points) = (w.start, w.before.clone());
        points.retain(|b| b.beat < start || b.beat > beat);
        points.extend_from_slice(&w.written);
        if let Some(t) = self.track_mut(track) {
            t.set_manual(param, norm);
            let e = t.envelope_mut(param);
            e.points = points;
            e.enabled = true;
            e.tidy();
        }
        self.publish();
        self.notify();
    }

    /// Release a touch: glide back to the envelope as it was, and save.
    fn release(&mut self, w: Touch) {
        let back = self.beat() + GLIDE_BACK * self.session.transport.tempo / 60.0;
        let span = (w.start, w.written.last().map_or(w.start, |b| b.beat));
        let Some(t) = self.track_mut(w.track) else {
            return;
        };
        let e = t.envelope_mut(w.param);
        e.simplify(span.0, span.1, SIMPLIFY);
        let prior = crate::automation::Envelope {
            param: w.param,
            points: w.before,
            enabled: true,
        };
        if let Some(prior) = prior.value_at(back) {
            e.points
                .retain(|b| b.beat <= back - WRITE_GRID || b.beat > back);
            e.points.push(Bp {
                beat: back,
                value: prior,
                curve: 0.0,
            });
            e.tidy();
        }
        self.save();
        self.publish();
    }
}

/// A control moved to `norm` (0…1): written as automation while armed
/// and playing; otherwise the manual value, overriding any automation
/// (an undo step if that changes anything).
pub fn set_param(st: &Shared, track: u32, param: Param, norm: f32) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let i = s.track_index(track)?;
    let norm = norm.clamp(0.0, 1.0);
    if s.auto_arm && s.activity.is_transport() {
        s.write(track, param, norm);
    } else {
        let t = &s.session.tracks[i];
        let plays = |e: &crate::automation::Envelope| e.param == param && e.plays();
        if t.manual_is(param, norm) && !t.automation.iter().any(plays) {
            return Ok(());
        }
        // One drag of a control is one step.
        s.checkpoint(
            "Change parameter",
            Some(super::history::key((track, param))),
        );
        let t = &mut s.session.tracks[i];
        t.set_manual(param, norm);
        if let Some(e) = t.automation.iter_mut().find(|e| plays(e)) {
            e.enabled = false;
        }
        s.save();
        s.publish();
    }
    s.push_faders();
    Ok(())
}

/// Called once per frame: touches that did not move since the last call
/// are released.
pub fn end_frame(st: &Shared) {
    let mut s = crate::studio::lock(st);
    let (live, done): (Vec<Touch>, Vec<Touch>) = std::mem::take(&mut s.touches)
        .into_iter()
        .partition(|w| w.alive);
    s.touches = live;
    for w in &mut s.touches {
        w.alive = false;
    }
    for w in done {
        s.release(w);
    }
}

/// Replace `param`'s breakpoints (an edit in its lane); it plays again.
/// An undo step if that changes the envelope; edits with the same
/// `gesture` (one drag) are one step.
pub fn set_envelope(
    st: &Shared,
    track: u32,
    param: Param,
    points: Vec<Bp>,
    gesture: Option<u64>,
) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let i = s.track_index(track)?;
    let mut next = crate::automation::Envelope {
        param,
        points,
        enabled: true,
    };
    next.tidy();
    let unchanged = match s.session.tracks[i].envelope(param) {
        Some(now) => *now == next,
        None => next.points.is_empty(),
    };
    if unchanged {
        return Ok(());
    }
    s.checkpoint("Edit automation", gesture);
    let t = &mut s.session.tracks[i];
    if next.points.is_empty() {
        t.automation.retain(|e| e.param != param);
    } else {
        *t.envelope_mut(param) = next;
    }
    s.save();
    s.publish();
    Ok(())
}

/// Re-Enable Automation: every overridden envelope plays again.
pub fn reenable_all(st: &Shared) {
    let mut s = crate::studio::lock(st);
    s.checkpoint("Re-enable automation", None);
    for t in &mut s.session.tracks {
        if t.automation.iter().all(|e| e.enabled) {
            continue;
        }
        for e in &mut t.automation {
            e.enabled = true;
        }
    }
    s.save();
    s.publish();
}

pub fn set_auto_arm(st: &Shared, on: bool) {
    let mut s = crate::studio::lock(st);
    if s.auto_arm != on {
        s.auto_arm = on;
        s.notify();
    }
}

/// Fold or unfold a track's automation lanes (the first unfold shows Volume).
pub fn toggle_lanes(st: &Shared, track: u32) {
    let mut s = crate::studio::lock(st);
    if let Some(t) = s.track_mut(track) {
        t.show_lanes = !t.show_lanes;
        if t.lanes.is_empty() {
            t.lanes.push(Param::Volume);
        }
    }
    s.save();
}

/// Show another lane: the first parameter without one.
pub fn add_lane(st: &Shared, track: u32) {
    let mut s = crate::studio::lock(st);
    let all = s.session.tracks.clone();
    let labels = s.plugins.get().map(|h| h.labels()).unwrap_or_default();
    if let Some(t) = s.track_mut(track) {
        if let Some(p) = choices(t, &all, &labels)
            .into_iter()
            .find(|p| !t.lanes.contains(p))
        {
            t.lanes.push(p);
            t.show_lanes = true;
        }
    }
    s.save();
}

/// Show `param` in lane `index` instead.
pub fn set_lane(st: &Shared, track: u32, index: usize, param: Param) {
    let mut s = crate::studio::lock(st);
    if let Some(t) = s.track_mut(track) {
        if t.lanes.contains(&param) {
            t.lanes.retain(|p| *p != param);
        }
        let i = index.min(t.lanes.len());
        if i < t.lanes.len() {
            t.lanes[i] = param;
        } else {
            t.lanes.push(param);
        }
    }
    s.save();
}

/// Hide lane `index` (its automation stays).
pub fn remove_lane(st: &Shared, track: u32, index: usize) {
    let mut s = crate::studio::lock(st);
    if let Some(t) = s.track_mut(track) {
        if index < t.lanes.len() {
            t.lanes.remove(index);
        }
        if t.lanes.is_empty() {
            t.show_lanes = false;
        }
    }
    s.save();
}
