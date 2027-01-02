//! The harmony track's edits (each an undo step) and detection from a
//! MIDI clip.

use super::Shared;
use crate::harmony::{Detection, Harmony, What};

/// The harmony track as it stands.
pub fn harmony(st: &Shared) -> Harmony {
    super::lock(st).session.harmony.clone()
}

/// Change the harmony track with `f`: one undo step named `label` when
/// it changes anything; refused (nothing changes) when `f` refuses.
pub fn edit_harmony(
    st: &Shared,
    label: &'static str,
    f: impl FnOnce(&mut Harmony) -> Result<(), String>,
) -> Result<(), String> {
    let mut s = super::lock(st);
    let mut h = s.session.harmony.clone();
    f(&mut h)?;
    let h = h.tidy()?;
    if h != s.session.harmony {
        s.checkpoint(label, None);
        s.session.harmony = h;
        s.save();
        let harmony = s.session.harmony.clone();
        let tempo = s.session.transport.tempo;
        if let Some(rig) = s.rig.as_mut() {
            if let Err(e) = rig.publish_harmony(&harmony, tempo) {
                s.notices.fail(super::Domain::Engine, e);
            }
        }
    }
    Ok(())
}

/// Replace the whole track.
pub fn set_harmony(st: &Shared, h: Harmony) -> Result<(), String> {
    edit_harmony(st, "Set harmony", |x| {
        *x = h;
        Ok(())
    })
}

pub fn set_chord(
    st: &Shared,
    beat: f64,
    chord: Option<stave_harmony::Symbol>,
) -> Result<(), String> {
    edit_harmony(st, "Set chord", |h| h.set_chord(beat, chord))
}

pub fn set_key(st: &Shared, beat: f64, key: stave_harmony::Key) -> Result<(), String> {
    edit_harmony(st, "Set key", |h| h.set_key(beat, key))
}

pub fn remove_harmony(st: &Shared, beat: f64, what: What) -> Result<(), String> {
    edit_harmony(st, "Remove harmony change", |h| h.remove(beat, what))
}

/// Detect the key and chords of MIDI clip `clip` on a `grid`-beat grid;
/// with `apply`, write them into the track over the clip's span (one
/// undo step).
pub fn detect_harmony(st: &Shared, clip: u32, grid: f64, apply: bool) -> Result<Detection, String> {
    if !(grid.is_finite() && grid > 0.0) {
        return Err(format!(
            "the detection grid must be more than 0 beats, not {grid}"
        ));
    }
    let c = {
        let s = super::lock(st);
        let c = s
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == clip)
            .ok_or("no such clip")?
            .clone();
        if !c.is_midi() {
            return Err("harmony is detected from a MIDI clip; this one is audio".into());
        }
        c
    };
    let d = crate::harmony::detect_clip(&c, grid);
    if apply {
        let (from, to) = (c.start, c.start + c.length);
        edit_harmony(st, "Detect harmony", |h| {
            *h = d.apply(h, from, to);
            Ok(())
        })?;
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harmony::{read_chord, read_key};
    use crate::session::{Kind, Note, Track};

    #[test]
    fn edits_are_undo_steps_and_a_refused_edit_changes_nothing() {
        let st = crate::studio::test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
        set_key(&st, 0.0, read_key("D minor").unwrap()).unwrap();
        set_chord(&st, 0.0, read_chord("Dm7").unwrap()).unwrap();
        set_chord(&st, 4.0, read_chord("G7").unwrap()).unwrap();
        assert_eq!(harmony(&st).chords.len(), 2);
        assert!(remove_harmony(&st, 8.0, What::Chord).is_err());
        assert_eq!(harmony(&st).chords.len(), 2);
        crate::studio::undo(&st).unwrap();
        assert_eq!(harmony(&st).chords.len(), 1);
        crate::studio::redo(&st).unwrap();
        assert_eq!(harmony(&st).chord_at(5.0).unwrap().to_string(), "G7");
        // Setting what is already there is not a step.
        let undo_label = crate::studio::snapshot(&st).can_undo;
        set_chord(&st, 4.0, read_chord("G7").unwrap()).unwrap();
        assert_eq!(crate::studio::snapshot(&st).can_undo, undo_label);
    }

    #[test]
    fn detection_reads_a_midi_clip_and_applies_as_one_step() {
        let st = crate::studio::test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
        let triad = |b: f64, ks: [u8; 4]| ks.map(|k| Note::new(b, 4.0, k, 0.8));
        let mut notes = Vec::new();
        notes.extend(triad(0.0, [45, 57, 60, 64]));
        notes.extend(triad(4.0, [38, 57, 62, 65]));
        notes.extend(triad(8.0, [40, 56, 59, 64]));
        notes.extend(triad(12.0, [45, 57, 60, 64]));
        let clip = crate::studio::add_midi_clip(&st, 1, 4.0, 16.0, notes).unwrap();
        let d = detect_harmony(&st, clip, 1.0, false).unwrap();
        assert_eq!(d.key.key.unwrap().to_string(), "A minor");
        assert!(harmony(&st).is_empty(), "a proposal writes nothing");
        detect_harmony(&st, clip, 1.0, true).unwrap();
        let h = harmony(&st);
        let names: Vec<String> = h
            .chords
            .iter()
            .map(|c| c.chord.map_or("N.C.".into(), |s| s.to_string()))
            .collect();
        assert_eq!(names, ["Am", "Dm", "E", "Am", "N.C."]);
        assert_eq!(h.chords[0].beat, 4.0);
        assert_eq!(h.key_at(4.0).unwrap().to_string(), "A minor");
        crate::studio::undo(&st).unwrap();
        assert!(harmony(&st).is_empty());
        assert!(detect_harmony(&st, 99, 1.0, false).is_err());
        assert!(detect_harmony(&st, clip, 0.0, false).is_err());
    }
}
