//! The mixer's controls: section headings, routing combos, toggles, the
//! level readout, knobs and the meter-with-fader.

use eframe::egui::{self, pos2, Align2, Painter, Rect, RichText, Sense, Shape, Stroke, Vec2};

use crate::theme::*;
use crate::widgets;

/// The fader's top, dB.
const CEIL: f32 = 6.0;

pub fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(SMALL).strong().color(DIM));
}

/// A routing slot with one choice so far (shown as a combo, as it will be).
pub fn fixed_combo(ui: &mut egui::Ui, id: &str, w: f32, text: &str) {
    egui::ComboBox::from_id_source(id)
        .selected_text(short(text, 13))
        .width(w - 8.0)
        .show_ui(ui, |ui| {
            let _ = ui.selectable_label(true, text);
        });
}

pub fn short(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    } else {
        s.to_string()
    }
}

pub fn toggle(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let text = RichText::new(label)
        .size(SMALL)
        .color(if on { GROUND } else { FG });
    ui.add(
        egui::Button::new(text)
            .fill(if on { AMBER } else { RAISE })
            .min_size(Vec2::new(0.0, 17.0)),
    )
}

/// A port chooser: `ports` by name, plus `none` (e.g. "Main") first if
/// given. Returns the pick: `Some(None)` for `none`, `Some(Some(name))`
/// for a port.
pub fn port_combo(
    ui: &mut egui::Ui,
    id: &str,
    w: f32,
    current: &str,
    ports: &[&str],
    none: Option<&str>,
) -> Option<Option<String>> {
    let mut pick = None;
    egui::ComboBox::from_id_source(id)
        .selected_text(short(current, 13))
        .width(w - 8.0)
        .show_ui(ui, |ui| {
            if let Some(n) = none {
                if ui.selectable_label(current == n, n).clicked() {
                    pick = Some(None);
                }
            }
            for p in ports {
                if ui.selectable_label(current == *p, *p).clicked() {
                    pick = Some(Some(p.to_string()));
                }
            }
        });
    pick
}

/// Where `db` sits on the fader (the volume automation law).
fn frac(db: f32) -> f32 {
    crate::automation::volume_norm(db)
}

fn db_of(f: f32) -> f32 {
    crate::automation::volume_db(f)
}

/// Automation state of a control: none, playing (red dot) or overridden
/// by a manual change (grey dot, until Re-Enable).
#[derive(Clone, Copy, PartialEq)]
pub enum Auto {
    None,
    Playing,
    Overridden,
}

impl Auto {
    pub fn of(t: &crate::session::Track, param: crate::automation::Param) -> Auto {
        match t.envelope(param) {
            Some(e) if e.plays() => Auto::Playing,
            Some(e) if !e.points.is_empty() => Auto::Overridden,
            _ => Auto::None,
        }
    }

    /// The dot, centred at `at`.
    pub fn paint(self, p: &Painter, at: egui::Pos2) {
        match self {
            Auto::None => {}
            Auto::Playing => {
                p.circle_filled(at, 3.0, RED);
            }
            Auto::Overridden => {
                p.circle_stroke(at, 2.5, Stroke::new(1.2_f32, DIM));
            }
        }
    }
}

/// The level readout pill: drag to change, double-click for 0 dB.
pub fn db_box(ui: &mut egui::Ui, rect: Rect, db: &mut f32) -> bool {
    let r = ui
        .interact(
            rect,
            ui.id().with(("db", rect.min.x as i32)),
            Sense::click_and_drag(),
        )
        .on_hover_text("Volume (drag; double-click for 0 dB)");
    let mut changed = false;
    if r.dragged() {
        *db = (*db - r.drag_delta().y * 0.4).clamp(-70.0, CEIL);
        changed = true;
    }
    if r.double_clicked() {
        *db = 0.0;
        changed = true;
    }
    ui.painter().rect_filled(rect, 9.0, GROUND);
    ui.painter()
        .rect_stroke(rect, 9.0, Stroke::new(1.0_f32, LINE));
    let text = if *db <= -70.0 {
        "-∞".to_string()
    } else {
        format!("{:.1}", db)
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, mono(SMALL), FG);
    changed
}

/// What a knob controls: a centred value −1…1 (pan) or a level 0…1 (send).
#[derive(Clone, Copy, PartialEq)]
pub enum Range {
    Bipolar,
    Unipolar,
}

/// A rotary knob: drag up/down, double-click for `default`. The arc is
/// lit from the centre (bipolar) or from the left stop (unipolar).
pub fn knob(
    ui: &mut egui::Ui,
    rect: Rect,
    value: &mut f32,
    range: Range,
    default: f32,
    tip: &str,
) -> bool {
    let r = ui
        .interact(
            rect,
            ui.id().with(("knob", rect.min.x as i32, rect.min.y as i32)),
            Sense::click_and_drag(),
        )
        .on_hover_text(tip);
    let (lo, hi) = if range == Range::Bipolar {
        (-1.0, 1.0)
    } else {
        (0.0, 1.0)
    };
    let mut changed = false;
    if r.dragged() {
        *value = (*value - r.drag_delta().y * 0.006 * (hi - lo)).clamp(lo, hi);
        changed = true;
    }
    if r.double_clicked() {
        *value = default;
        changed = true;
    }
    let (c, rad) = (rect.center(), rect.width() / 2.0 - 3.0);
    // Angle of a −1…1 position: the knob sweeps 270°, 0 pointing up.
    let ang = |v: f32| std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * 0.75 * v;
    let arc = |from: f32, to: f32| -> Vec<egui::Pos2> {
        (0..=24)
            .map(|i| {
                let a = from + (to - from) * i as f32 / 24.0 - std::f32::consts::PI;
                pos2(c.x + rad * a.cos(), c.y + rad * a.sin())
            })
            .collect()
    };
    let pos = if range == Range::Bipolar {
        *value
    } else {
        *value * 2.0 - 1.0
    };
    let start = if range == Range::Bipolar { 0.0 } else { -1.0 };
    p_line(
        ui.painter(),
        arc(ang(-1.0), ang(1.0)),
        Stroke::new(2.5_f32, LINE),
    );
    if (pos - start).abs() > 0.005 {
        p_line(
            ui.painter(),
            arc(ang(start), ang(pos)),
            Stroke::new(2.5_f32, AMBER),
        );
    }
    let a = ang(pos) - std::f32::consts::PI;
    ui.painter().line_segment(
        [
            c,
            pos2(c.x + (rad - 1.0) * a.cos(), c.y + (rad - 1.0) * a.sin()),
        ],
        Stroke::new(2.0_f32, FG),
    );
    changed
}

/// "C", "12L", "40R" for a pan position.
pub fn pan_label(pan: f32) -> String {
    if pan.abs() < 0.005 {
        "C".to_string()
    } else {
        format!(
            "{}{}",
            (pan.abs() * 50.0).round(),
            if pan < 0.0 { "L" } else { "R" }
        )
    }
}

/// "-∞" or "-12.0 dB".
pub fn db_text(db: f32) -> String {
    if db <= -70.0 {
        "-∞ dB".to_string()
    } else {
        format!("{db:.1} dB")
    }
}

pub fn p_line(p: &Painter, pts: Vec<egui::Pos2>, s: Stroke) {
    p.add(Shape::line(pts, s));
}

/// The dB marks a meter `height` px tall labels, with labels `label` px
/// tall: as many of 0, 60, 24, 12, 48, 36 (in that order of importance)
/// as fit without two labels touching, top to bottom. A short meter
/// shows fewer numbers rather than numbers on top of each other.
pub fn scale_marks(height: f32, label: f32) -> Vec<i32> {
    const PRIORITY: [i32; 6] = [0, -60, -24, -12, -48, -36];
    let gap = label + 2.0;
    let y = |m: i32| (1.0 - frac(m as f32)) * height;
    let mut kept: Vec<i32> = Vec::new();
    for m in PRIORITY {
        if kept.iter().all(|&k| (y(k) - y(m)).abs() >= gap) {
            kept.push(m);
        }
    }
    // Too short for even two labels apart: just the top one, if it fits.
    if height < label {
        kept.clear();
    }
    kept.sort_unstable_by(|a, b| b.cmp(a));
    kept
}

/// Meter, dB scale and fader arrow. Drag anywhere on it to set the
/// volume; double-click for 0 dB. `dotted`: a MIDI track (no audio yet).
pub fn fader(ui: &mut egui::Ui, rect: Rect, level_db: f32, db: &mut f32, dotted: bool) -> bool {
    let r = ui.interact(
        rect,
        ui.id().with(("fader", rect.min.x as i32)),
        Sense::click_and_drag(),
    );
    let track = Rect::from_min_max(
        pos2(rect.left() + 14.0, rect.top() + 6.0),
        pos2(rect.left() + 24.0, rect.bottom() - 6.0),
    );
    let y_of = |f: f32| track.bottom() - f * track.height();
    let mut changed = false;
    if r.dragged() {
        if let Some(p) = r.interact_pointer_pos() {
            *db = db_of(((track.bottom() - p.y) / track.height()).clamp(0.0, 1.0));
            changed = true;
        }
    }
    if r.double_clicked() {
        *db = 0.0;
        changed = true;
    }
    let p = ui.painter();
    if dotted {
        for i in 0..14 {
            let y = track.top() + i as f32 * track.height() / 13.0;
            p.circle_filled(pos2(track.center().x, y), 2.5, RAISE);
        }
    } else {
        p.rect_filled(track, 1.0, GROUND);
        p.rect_stroke(track, 1.0, Stroke::new(1.0_f32, LINE));
        let f = frac(level_db);
        if f > 0.0 {
            p.rect_filled(
                Rect::from_min_max(
                    pos2(track.left() + 1.0, y_of(f)),
                    pos2(track.right() - 1.0, track.bottom() - 1.0),
                ),
                0.0,
                widgets::level_colour(level_db, 0.0),
            );
        }
    }
    for mark in scale_marks(track.height(), MARK) {
        let y = y_of(frac(mark as f32));
        p.text(
            pos2(track.right() + 6.0, y),
            Align2::LEFT_CENTER,
            (-mark).to_string(),
            sans(MARK),
            DIM,
        );
    }
    if !dotted {
        let y = y_of(frac(*db));
        p.add(Shape::convex_polygon(
            vec![
                pos2(track.left() - 11.0, y - 6.0),
                pos2(track.left() - 1.0, y),
                pos2(track.left() - 11.0, y + 6.0),
            ],
            if r.hovered() || r.dragged() { FG } else { LIT },
            Stroke::NONE,
        ));
    }
    changed
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    /// At every height, the labels drawn never overlap, run top to bottom,
    /// and a tall meter shows all six.
    #[test]
    fn meter_labels_never_collide_at_any_height() {
        for h in 0..=600 {
            let h = h as f32;
            let marks = scale_marks(h, MARK);
            let ys: Vec<f32> = marks.iter().map(|&m| (1.0 - frac(m as f32)) * h).collect();
            for w in ys.windows(2) {
                assert!(
                    w[1] - w[0] >= MARK + 2.0 - 1e-3,
                    "h={h}: {marks:?} at {ys:?}"
                );
            }
            assert!(
                marks.windows(2).all(|w| w[0] > w[1]),
                "h={h}: not top to bottom"
            );
        }
        assert_eq!(scale_marks(400.0, MARK), vec![0, -12, -24, -36, -48, -60]);
        assert!(scale_marks(5.0, MARK).is_empty());
    }
}
