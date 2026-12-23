//! MIDI clips: making one on a MIDI track and editing its notes (each an
//! undo step; a drag in the note editor is one, by its gesture key).

use super::{Shared, Studio};
use crate::session::{Clip, Expr, ExprKind, Kind, Note};

/// Highest MIDI key.
const TOP_KEY: u8 = 127;

impl Studio {
    /// Bring the instruments' notes in line with the session.
    fn notes_changed(&mut self) {
        self.save();
        self.rebuild();
    }
}

/// Tidy notes: in range, positive length, sorted by time then key.
pub(super) fn tidy(mut notes: Vec<Note>) -> Vec<Note> {
    notes.retain(|n| n.len > 0.0 && n.beat >= 0.0 && n.key <= TOP_KEY);
    for n in &mut notes {
        n.velocity = n.velocity.clamp(0.0, 1.0);
    }
    notes.sort_by(|a, b| a.beat.total_cmp(&b.beat).then(a.key.cmp(&b.key)));
    notes
}

/// Tidy expression: at or after the source's start, values in range,
/// sorted by time (a move's order within one beat kept).
pub(super) fn tidy_expression(mut expression: Vec<Expr>) -> Vec<Expr> {
    expression.retain(|x| x.beat >= 0.0 && x.beat.is_finite());
    for x in &mut expression {
        let lo = if x.kind == ExprKind::PitchBend {
            -1.0
        } else {
            0.0
        };
        x.value = x.value.clamp(lo, 1.0);
    }
    expression.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    expression
}

/// A new MIDI clip on MIDI track `track` at `start` beats, `beats` long,
/// holding `notes`; returns its id.
pub fn add_midi_clip(
    st: &Shared,
    track: u32,
    start: f64,
    beats: f64,
    notes: Vec<Note>,
) -> Result<u32, String> {
    let mut s = crate::studio::lock(st);
    let ti = s
        .session
        .tracks
        .iter()
        .position(|t| t.id == track)
        .ok_or("no such track")?;
    if s.session.tracks[ti].kind != Kind::Midi {
        return Err("MIDI clips go on MIDI tracks".into());
    }
    if s.session.tracks[ti].frozen.is_some() {
        return Err(super::FROZEN.into());
    }
    if beats <= 0.0 {
        return Err("a clip needs a length".into());
    }
    s.checkpoint("New MIDI clip", None);
    s.session.next_clip += 1;
    let id = s.session.next_clip;
    let n = s.session.tracks[ti].clips.len() + 1;
    let name = format!("{} {n}", s.session.tracks[ti].name);
    let clip = Clip {
        id,
        name,
        file: String::new(),
        start: start.max(0.0),
        offset: 0.0,
        length: beats,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        notes: tidy(notes).into(),
        expression: Vec::new(),
        transpose: 0,
        detune: 0,
    };
    s.place(ti, clip);
    s.notes_changed();
    Ok(id)
}

/// Replace clip `clip`'s notes. `gesture` coalesces a drag into one undo step.
pub fn set_notes(
    st: &Shared,
    clip: u32,
    notes: Vec<Note>,
    gesture: Option<u64>,
) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let (ti, ci) = s
        .session
        .tracks
        .iter()
        .enumerate()
        .find_map(|(ti, t)| t.clips.iter().position(|c| c.id == clip).map(|ci| (ti, ci)))
        .ok_or("no such clip")?;
    if s.session.tracks[ti].kind != Kind::Midi {
        return Err("only MIDI clips hold notes".into());
    }
    if s.session.tracks[ti].frozen.is_some() {
        return Err(super::FROZEN.into());
    }
    s.checkpoint("Edit notes", gesture);
    s.session.tracks[ti].clips[ci].notes = tidy(notes).into();
    s.notes_changed();
    Ok(())
}

/// The `index`th note of MIDI clip `clip` (in the clip's order).
pub fn note(st: &Shared, clip: u32, index: usize) -> Result<Note, String> {
    let s = crate::studio::lock(st);
    let c = s
        .session
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| c.id == clip)
        .ok_or("no such clip")?;
    c.notes.get(index).cloned().ok_or_else(|| {
        format!(
            "clip {clip} has {} notes; there is no note {index}",
            c.notes.len()
        )
    })
}

/// Replace the `kind` curve of note `index` in MIDI clip `clip` with
/// `points` (`[beat from the note's start, value]`; none clears it); one
/// undo step.
pub fn set_note_expression(
    st: &Shared,
    clip: u32,
    index: usize,
    kind: crate::note_expr::NoteExprKind,
    points: Vec<[f32; 2]>,
) -> Result<(), String> {
    let mut notes = crate::studio::lock(st)
        .session
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| c.id == clip)
        .ok_or("no such clip")?
        .notes
        .to_vec();
    let n = notes
        .get_mut(index)
        .ok_or_else(|| format!("clip {clip} has no note {index}"))?;
    if points.len() > crate::note_expr::MAX_POINTS {
        return Err(format!(
            "{} points: a curve holds at most {}",
            points.len(),
            crate::note_expr::MAX_POINTS
        ));
    }
    crate::note_expr::set_curve(&mut n.expression, kind, points);
    set_notes(st, clip, notes, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_drops_empty_and_sorts() {
        let n = |beat, len, key| Note {
            beat,
            len,
            key,
            velocity: 1.5,
            ..Default::default()
        };
        let out = tidy(vec![
            n(2.0, 1.0, 60),
            n(0.0, 0.0, 61),
            n(0.0, 1.0, 64),
            n(0.0, 1.0, 62),
        ]);
        assert_eq!(
            out.iter().map(|n| (n.beat, n.key)).collect::<Vec<_>>(),
            vec![(0.0, 62), (0.0, 64), (2.0, 60)]
        );
        assert!(out.iter().all(|n| n.velocity == 1.0));
    }

    fn keys() -> Shared {
        let mut s = Studio::empty(
            std::env::temp_dir().join(format!("bitdepth-midi-tempo-{}", std::process::id())),
        );
        s.session.tracks = vec![crate::session::Track::new(1, Kind::Midi, "Keys".into())].into();
        std::sync::Arc::new(std::sync::Mutex::new(s))
    }

    #[test]
    fn a_tempo_change_keeps_midi_clips_and_notes_on_the_grid() {
        let st = keys();
        let note = Note {
            beat: 1.0,
            len: 0.5,
            key: 60,
            velocity: 0.8,
            ..Default::default()
        };
        let id = add_midi_clip(&st, 1, 4.0, 4.0, vec![note]).unwrap();
        crate::studio::set_transport(&st, |t| t.tempo = 90.0).unwrap();
        let s = crate::studio::lock(&st);
        let c = &s.session.tracks[0].clips[0];
        assert_eq!(
            (c.id, c.start, c.end(90.0)),
            (id, 4.0, 8.0),
            "a bar at 4 is still bar 2..3"
        );
        // The note plays on beat 5 at the new tempo: 5 beats at 90 BPM, 48 kHz.
        let (timed, _, _) = crate::plugins::timed(&s.session.tracks[0], 90.0, 48_000.0);
        assert_eq!((timed[0].on, timed[0].off), (160_000, 176_000));
    }

    #[test]
    fn splitting_and_trimming_a_midi_clip_work_in_beats_at_any_tempo() {
        let st = keys();
        crate::studio::set_transport(&st, |t| t.tempo = 73.0).unwrap();
        let id = add_midi_clip(&st, 1, 0.0, 8.0, Vec::new()).unwrap();
        crate::studio::split(&st, &[id], 3.0);
        {
            let s = crate::studio::lock(&st);
            let spans: Vec<(f64, f64, f64)> = s.session.tracks[0]
                .clips
                .iter()
                .map(|c| (c.start, c.offset, c.length))
                .collect();
            assert_eq!(spans, vec![(0.0, 0.0, 3.0), (3.0, 3.0, 5.0)]);
        }
        crate::studio::trim_clip(&st, id, 1.0, 1.0, 1.5);
        let s = crate::studio::lock(&st);
        let c = s.session.tracks[0]
            .clips
            .iter()
            .find(|c| c.id == id)
            .unwrap();
        assert_eq!(
            (c.start, c.offset, c.length, c.end(73.0)),
            (1.0, 1.0, 1.5, 2.5)
        );
    }
}
