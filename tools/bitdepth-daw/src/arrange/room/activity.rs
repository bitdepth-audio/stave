//! Off-RT live note inspection (sequenced clips + held controller/audition notes),
//! floor transient ripples, and Option+Click instrument audition timers.

use std::collections::HashMap;

use eframe::egui::Color32;

use super::instruments::Archetype;
use super::math::Vec3;
use super::render::Scene3D;
use crate::studio::{self, Shared, Snapshot};

/// Collect currently sounding MIDI pitches per track ID cleanly off the audio thread:
/// combines live/auditioned keys in `s.active_notes` with active clip notes when playing.
pub fn active_notes_by_track(s: &Snapshot) -> HashMap<u32, Vec<u8>> {
    if s.active_notes.is_empty() && !s.activity.is_transport() {
        return HashMap::new();
    }
    let mut map: HashMap<u32, Vec<u8>> = HashMap::new();
    for &(track_id, key) in &s.active_notes {
        let entry = map.entry(track_id).or_default();
        if !entry.contains(&key) {
            entry.push(key);
        }
    }
    if s.activity.is_transport() {
        let beat = s.beat;
        for t in &s.tracks {
            if t.mute || t.clips.is_empty() {
                continue;
            }
            for c in &t.clips {
                if beat < c.start || beat >= c.start + c.length || c.notes.is_empty() {
                    continue;
                }
                let local = beat - c.start + c.offset;
                for n in &c.notes {
                    if n.beat <= local && local < n.beat + n.len {
                        let entry = map.entry(t.id).or_default();
                        if !entry.contains(&n.key) {
                            entry.push(n.key);
                        }
                    }
                }
            }
        }
    }
    map
}

#[derive(Clone, Copy)]
struct Ripple {
    x: f32,
    z: f32,
    age: f32,
    max_age: f32,
    color: Color32,
}

#[derive(Default)]
pub struct RippleState {
    ripples: Vec<Ripple>,
    prev_meters: HashMap<u32, f32>,
    prev_note_counts: HashMap<u32, usize>,
}

impl RippleState {
    pub fn clear(&mut self) {
        self.ripples.clear();
        self.prev_meters.clear();
        self.prev_note_counts.clear();
    }

    pub fn has_active(&self) -> bool {
        !self.ripples.is_empty()
    }

    /// Detect transient/note onsets across visible items `(id, x, z, meter, note_count, color)`,
    /// spawn floor ripples (capped at 40), advance existing ones, and draw them into `scene`.
    pub fn update_and_draw(
        &mut self,
        scene: &mut Scene3D,
        dt: f32,
        items: &[(u32, f32, f32, f32, usize, Color32)],
    ) {
        for &(id, x, z, meter, note_count, color) in items {
            let prev_m = self.prev_meters.insert(id, meter).unwrap_or(0.0);
            let prev_n = self.prev_note_counts.insert(id, note_count).unwrap_or(0);
            let transient = (meter - prev_m > 0.14 && meter > 0.18) || note_count > prev_n;
            if transient && self.ripples.len() < 40 {
                self.ripples.push(Ripple {
                    x,
                    z,
                    age: 0.0,
                    max_age: 0.72,
                    color,
                });
            }
        }

        self.ripples.retain_mut(|r| {
            r.age += dt;
            r.age < r.max_age
        });

        if self.ripples.is_empty() {
            return;
        }
        scene.begin_floor();
        for r in &self.ripples {
            let t = (r.age / r.max_age).clamp(0.0, 1.0);
            let radius = 0.55 + t * 1.45;
            let alpha = ((1.0 - t) * (1.0 - t) * 145.0) as u8;
            let c = Color32::from_rgba_unmultiplied(r.color.r(), r.color.g(), r.color.b(), alpha);
            scene.add_ring(Vec3::new(r.x, 0.017, r.z), radius, 22, 1.4 * (1.0 - 0.4 * t), c);
        }
    }
}

/// Manages short audition note-on / note-off gestures triggered by Option+Click in the 3D room.
#[derive(Default)]
pub struct AuditionState {
    pending: Vec<(u32, u8, f64)>,
    step: usize,
}

impl AuditionState {
    pub fn has_active(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn trigger(&mut self, st: &Shared, track_id: u32, arch: Archetype, now: f64) {
        let keys: &[u8] = match arch {
            Archetype::DrumKit => &[36, 38, 42],
            Archetype::BassRig => &[36, 40, 43],
            Archetype::GuitarRig => &[52, 55, 59],
            Archetype::SynthKeys | Archetype::Pedestal => &[60, 64, 67, 72],
            _ => &[60],
        };
        let key = keys[self.step % keys.len()];
        self.step = self.step.wrapping_add(1);
        studio::audition_note(st, track_id, key, true);
        self.pending.push((track_id, key, now + 0.22));
    }

    pub fn tick(&mut self, st: &Shared, now: f64) {
        let mut i = 0;
        while i < self.pending.len() {
            if now >= self.pending[i].2 {
                let (track_id, key, _) = self.pending.remove(i);
                studio::audition_note(st, track_id, key, false);
            } else {
                i += 1;
            }
        }
    }

    pub fn release_all(&mut self, st: &Shared) {
        for (track_id, key, _) in self.pending.drain(..) {
            studio::audition_note(st, track_id, key, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clip, Kind, Note, Track};
    use crate::studio::{Activity, snapshot, test_shared};

    #[test]
    fn active_notes_combines_live_and_clip_notes_off_rt() {
        let mut t = Track::new(1, Kind::Midi, "Keys".into());
        t.clips.push(Clip {
            id: 10,
            name: "Part".into(),
            file: String::new(),
            start: 1.0,
            offset: 0.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: vec![Note::new(0.5, 1.0, 64, 0.9)].into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        let st = test_shared(vec![t]);
        studio::audition_note(&st, 1, 60, true);
        let mut s = snapshot(&st);
        s.activity = Activity::Playing;
        s.beat = 1.75; // clip local = 0.75, inside [0.5, 1.5)
        let map = active_notes_by_track(&s);
        let notes = map.get(&1).unwrap();
        assert!(notes.contains(&60));
        assert!(notes.contains(&64));
    }

    #[test]
    fn ripples_spawn_on_transients_and_expire() {
        let mut state = RippleState::default();
        let mut scene = Scene3D::default();
        state.update_and_draw(&mut scene, 0.016, &[(1, 0.0, 0.0, 0.5, 0, Color32::WHITE)]);
        assert!(state.has_active());
        state.update_and_draw(&mut scene, 0.8, &[]);
        assert!(!state.has_active());
    }

    #[test]
    fn audition_state_triggers_and_releases_keys() {
        let st = test_shared(vec![Track::new(1, Kind::Midi, "Drums".into())]);
        let mut aud = AuditionState::default();
        aud.trigger(&st, 1, Archetype::DrumKit, 1.0);
        assert!(aud.has_active());
        assert!(!snapshot(&st).active_notes.is_empty());
        aud.tick(&st, 1.3);
        assert!(!aud.has_active());
        assert!(snapshot(&st).active_notes.is_empty());
    }
}
