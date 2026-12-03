//! The audio clip view, in the bottom panel's Clip tab (as Ableton's
//! clip view for an audio clip): the clip's Pitch box, Transpose in
//! semitones and Detune in cents. Pitch keeps the clip's length and
//! timing. Each control is a knob (drag up and down, double-click for 0)
//! over a number (drag sideways, or double-click to type); one drag is
//! one undo step.

use eframe::egui::{self, pos2, Align2, FontId, Rect, Stroke, Vec2};

use crate::mixer::controls::{knob, Range};
use crate::session::{Clip, Track, DETUNE, TRANSPOSE};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

const HEAD: f32 = 24.0;
const KNOB: f32 = 40.0;
const COLUMN: f32 = 76.0;

/// A clip's pitch as its badge reads: "+3 st", "-12 ct", "+3 st +12 ct";
/// None when unpitched.
pub fn pitch_label(c: &Clip) -> Option<String> {
    let parts: Vec<String> = [(c.transpose, "st"), (c.detune, "ct")]
        .into_iter()
        .filter(|(v, _)| *v != 0)
        .map(|(v, unit)| format!("{v:+} {unit}"))
        .collect();
    (!parts.is_empty() && !c.is_midi()).then(|| parts.join(" "))
}

/// Whether `c`'s pitched audio is still being rendered (it is silent).
pub fn rendering(c: &Clip, s: &Snapshot) -> bool {
    c.pitch_cents() != 0
        && s.media.contains_key(&c.file)
        && !s.media.contains_key(c.source().as_ref())
}

/// Show `clip` (an audio clip on `track`) in `area`, the panel's body.
pub fn show(ui: &mut egui::Ui, area: Rect, track: &Track, clip: &Clip, s: &Snapshot, st: &Shared) {
    let p = ui.painter().clone();
    let head = Rect::from_min_size(area.min, Vec2::new(area.width(), HEAD));
    p.rect_filled(head, 0.0, PANEL);
    p.line_segment(
        [head.left_bottom(), head.right_bottom()],
        Stroke::new(1.0, LINE),
    );
    p.text(
        head.left_center() + Vec2::new(10.0, 0.0),
        Align2::LEFT_CENTER,
        format!("{}  ·  {}", track.name, clip.name),
        FontId::proportional(12.0),
        FG,
    );
    p.text(
        head.right_center() - Vec2::new(10.0, 0.0),
        Align2::RIGHT_CENTER,
        &clip.file,
        FontId::proportional(11.0),
        DIM,
    );
    let body = Rect::from_min_max(pos2(area.left(), head.bottom()), area.max);
    p.rect_filled(body, 0.0, GROUND);

    // The Pitch box.
    let frozen = track.frozen.is_some();
    let bx = Rect::from_min_size(
        body.min + Vec2::splat(10.0),
        Vec2::new(2.0 * COLUMN + 16.0, 128.0),
    );
    p.rect_filled(bx, 3.0, PANEL);
    p.rect_stroke(bx, 3.0, Stroke::new(1.0, LINE));
    p.text(
        bx.left_top() + Vec2::new(8.0, 10.0),
        Align2::LEFT_CENTER,
        "Pitch",
        FontId::proportional(10.5),
        DIM,
    );
    let (mut transpose, mut detune) = (clip.transpose, clip.detune);
    let mut changed = false;
    let columns = [
        (
            "Transpose",
            "st",
            &mut transpose,
            TRANSPOSE,
            0.1,
            "Transpose: semitones up or down, the length kept (drag; double-click for 0)",
        ),
        (
            "Detune",
            "ct",
            &mut detune,
            DETUNE,
            0.25,
            "Detune: cents up or down (drag; double-click for 0)",
        ),
    ];
    for (i, (name, unit, value, range, speed, tip)) in columns.into_iter().enumerate() {
        let left = bx.left() + 8.0 + i as f32 * COLUMN;
        let centre = left + COLUMN / 2.0;
        let k = Rect::from_center_size(
            pos2(centre, bx.top() + 24.0 + KNOB / 2.0),
            Vec2::splat(KNOB),
        );
        // Knob position −1…1; the fraction a drag has moved is kept
        // between frames, so a slow drag still steps.
        let top = *range.end() as f32;
        let id = ui.id().with(("clip pitch", clip.id, name));
        let mut v = ui
            .data(|d| d.get_temp::<f32>(id))
            .unwrap_or(*value as f32 / top);
        if !frozen && knob(ui, k, &mut v, Range::Bipolar, 0.0, tip) {
            *value = (v * top).round() as i32;
            ui.data_mut(|d| d.insert_temp(id, v));
            changed = true;
        }
        if !ui.input(|i| i.pointer.any_down()) {
            ui.data_mut(|d| d.remove::<f32>(id));
        }
        let n = Rect::from_center_size(
            pos2(centre, k.bottom() + 16.0),
            Vec2::new(COLUMN - 14.0, 18.0),
        );
        let drag = egui::DragValue::new(value)
            .speed(speed)
            .clamp_range(range)
            .suffix(format!(" {unit}"))
            .custom_formatter(|v, _| {
                if v == 0.0 {
                    "0".into()
                } else {
                    format!("{v:+.0}")
                }
            });
        if ui.put(n, drag).on_hover_text(tip).changed() && !frozen {
            changed = true;
        }
        p.text(
            pos2(centre, n.bottom() + 12.0),
            Align2::CENTER_CENTER,
            name,
            FontId::proportional(10.5),
            FG,
        );
    }
    if changed {
        if let Err(e) = studio::set_pitch(st, clip.id, transpose, detune) {
            p.text(
                pos2(bx.right() + 14.0, bx.top() + 10.0),
                Align2::LEFT_CENTER,
                e,
                FontId::proportional(11.0),
                RED,
            );
        }
    }
    let note = if frozen {
        (
            "The track is frozen: unfreeze it to change the pitch".to_string(),
            DIM,
        )
    } else if rendering(clip, s) {
        (
            "Rendering the new pitch… (the clip is silent until it is ready)".to_string(),
            AMBER,
        )
    } else if clip.pitch_cents() != 0 {
        (
            format!(
                "{}: same length and timing",
                pitch_label(clip).unwrap_or_default()
            ),
            DIM,
        )
    } else {
        (
            "Transpose or detune: the length and timing stay".to_string(),
            DIM,
        )
    };
    p.text(
        pos2(bx.left(), bx.bottom() + 14.0),
        Align2::LEFT_CENTER,
        note.0,
        FontId::proportional(11.0),
        note.1,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_reads_semitones_then_cents() {
        let c = Clip {
            id: 1,
            name: String::new(),
            file: "a.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        assert_eq!(pitch_label(&c), None);
        assert_eq!(
            pitch_label(&Clip {
                transpose: 3,
                ..c.clone()
            })
            .as_deref(),
            Some("+3 st")
        );
        assert_eq!(
            pitch_label(&Clip {
                detune: -12,
                ..c.clone()
            })
            .as_deref(),
            Some("-12 ct")
        );
        assert_eq!(
            pitch_label(&Clip {
                transpose: -7,
                detune: 5,
                ..c.clone()
            })
            .as_deref(),
            Some("-7 st +5 ct")
        );
        assert_eq!(
            pitch_label(&Clip {
                file: String::new(),
                transpose: 2,
                ..c
            }),
            None,
            "a MIDI clip has none"
        );
    }
}
