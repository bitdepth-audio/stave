//! The painted controls the views share: the lit button, the remove
//! cross, the power light, hairline rules, and level readings (a peak in
//! decibels, its colour, its bar and its fall).

use std::hash::Hash;

use eframe::egui::{self, pos2, Color32, Painter, Pos2, Rect, Sense, Stroke, Vec2};

use crate::theme::*;

/// A lit button's edge.
#[derive(Clone, Copy)]
pub enum Edge {
    None,
    /// A hairline, lit or not.
    Line,
    /// A hairline that takes the lit colour.
    Lit,
}

/// Where the views' lit buttons differ: corner radius, edge, the glyph's
/// ink while unlit, and the ground under the pointer.
#[derive(Clone, Copy)]
pub struct Look {
    pub round: f32,
    pub edge: Edge,
    pub ink: Color32,
    pub hover: Color32,
}

impl Look {
    /// The mixer's solo and arm.
    pub const MIXER: Look = Look {
        round: 2.0,
        edge: Edge::Line,
        ink: FG,
        hover: HOVER,
    };
    /// The mixer's track activator: dim when off, the pointer does not light it.
    pub const ACTIVATOR: Look = Look {
        ink: DIM,
        hover: RAISE,
        ..Look::MIXER
    };
    /// The arrangement header's: dim until lit, the edge lit with it.
    pub const HEADER: Look = Look {
        edge: Edge::Lit,
        ink: DIM,
        ..Look::MIXER
    };
    /// The top bar's tools: rounder, no edge.
    pub const TOOL: Look = Look {
        round: 3.0,
        edge: Edge::None,
        ..Look::MIXER
    };
}

/// A lit button's ground on `r`: `on` fills it with `lit`. Returns whether
/// it was clicked and the ink for the glyph the caller paints on it.
pub fn button(
    ui: &egui::Ui,
    r: Rect,
    id: impl Hash,
    on: bool,
    lit: Color32,
    tip: &str,
    look: Look,
) -> (bool, Color32) {
    let resp = ui
        .interact(r, ui.id().with(id), Sense::click())
        .on_hover_text(tip);
    let ground = if on {
        lit
    } else if resp.hovered() {
        look.hover
    } else {
        RAISE
    };
    ui.painter().rect_filled(r, look.round, ground);
    let edge = match look.edge {
        Edge::None => None,
        Edge::Line => Some(LINE),
        Edge::Lit => Some(if on { lit } else { LINE }),
    };
    if let Some(edge) = edge {
        ui.painter()
            .rect_stroke(r, look.round, Stroke::new(1.0_f32, edge));
    }
    (resp.clicked(), if on { GROUND } else { look.ink })
}

/// A × reaching `reach` each way from `c`.
pub fn cross(p: &Painter, c: Pos2, reach: f32, pen: Stroke) {
    for up in [-reach, reach] {
        p.line_segment([c + Vec2::new(-reach, up), c + Vec2::new(reach, -up)], pen);
    }
}

/// An insert's power light on `r`, lit while the plugin is in the path;
/// returns whether it was clicked.
pub fn power(ui: &egui::Ui, r: Rect, id: impl Hash, bypassed: bool, radius: f32) -> bool {
    let resp = ui
        .interact(r, ui.id().with(id), Sense::click())
        .on_hover_text(if bypassed { "Turn on" } else { "Bypass" });
    let lamp = if bypassed { LINE } else { AMBER };
    ui.painter().circle_filled(r.center(), radius, lamp);
    resp.clicked()
}

/// A hairline from `a` to `b`.
pub fn rule(p: &Painter, a: Pos2, b: Pos2) {
    p.line_segment([a, b], Stroke::new(1.0_f32, LINE));
}

/// A peak as decibels (silence reads −120).
/// The quietest level a meter draws (its scale's bottom mark): a peak
/// below it draws nothing, so it never needs a frame.
pub const METER_FLOOR_DB: f32 = -60.0;

/// Whether a meter at `peak` (linear) draws anything.
pub fn meter_visible(peak: f32) -> bool {
    db(peak) > METER_FLOOR_DB
}

pub fn db(peak: f32) -> f32 {
    if peak > 0.0 {
        20.0 * peak.log10()
    } else {
        -120.0
    }
}

/// A level's colour: red above `clip` dB, amber above −12, else teal.
pub fn level_colour(db: f32, clip: f32) -> Color32 {
    if db > clip {
        RED
    } else if db > -12.0 {
        AMBER
    } else {
        TEAL
    }
}

/// A bar on `r` filled from the bottom to `fraction` of its height.
pub fn bar(p: &Painter, r: Rect, fraction: f32, colour: Color32) {
    p.rect_filled(r, 1.0, GROUND);
    let top = r.bottom() - fraction.clamp(0.0, 1.0) * r.height();
    p.rect_filled(Rect::from_min_max(pos2(r.left(), top), r.max), 1.0, colour);
}

/// A reading that rises at once and falls at a steady rate, in real time
/// (so it is right when its view was not drawn for a while).
#[derive(Clone, Copy)]
pub struct Falling {
    pub value: f32,
    /// When it was last shown, seconds.
    pub at: f64,
}

impl Falling {
    /// Show `value` at `now`: it, or the last reading fallen `rate` a second since.
    pub fn show(&mut self, value: f32, now: f64, rate: f32) -> f32 {
        self.value = value.max(self.value - rate * (now - self.at).max(0.0) as f32);
        self.at = now;
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_rises_at_once_and_falls_at_its_rate() {
        let mut level = Falling {
            value: -120.0,
            at: 0.0,
        };
        assert_eq!(level.show(db(1.0), 1.0, 40.0), 0.0);
        assert_eq!(level.show(db(0.0), 1.5, 40.0), -20.0);
        assert_eq!(level.show(-6.0, 1.75, 40.0), -6.0);
        // Time running backwards (a reused key) does not raise it.
        assert_eq!(level.show(-120.0, 1.0, 40.0), -6.0);
        assert!((db(0.1) + 20.0).abs() < 1e-4);
    }

    #[test]
    fn levels_colour_by_their_headroom() {
        assert_eq!(level_colour(0.1, 0.0), RED);
        assert_eq!(level_colour(-2.0, 0.0), AMBER);
        assert_eq!(level_colour(-2.0, -3.0), RED);
        assert_eq!(level_colour(-12.0, 0.0), TEAL);
    }
}

/// `text` shortened with "…" so it is at most `max_w` wide in `font`
/// (whole when it fits; just "…" when not even one letter does; empty
/// when not even that fits). Names are elided, never sliced mid-letter
/// by a clip.
pub fn elide(ctx: &egui::Context, text: &str, font: &egui::FontId, max_w: f32) -> String {
    let width = |s: &str| {
        ctx.fonts(|f| {
            f.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    if width(text) <= max_w {
        return text.to_owned();
    }
    if width("…") > max_w {
        return String::new();
    }
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).skip(1).collect();
    // The longest prefix that still fits with the ellipsis (binary search).
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate = format!("{}…", text[..ends[mid - 1]].trim_end());
        if width(&candidate) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        "…".to_owned()
    } else {
        format!("{}…", text[..ends[lo - 1]].trim_end())
    }
}

/// Paint `text` at `pos` (aligned by `align`), elided to `max_w`.
pub fn text_fit(
    p: &Painter,
    pos: Pos2,
    align: egui::Align2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> Rect {
    let shown = elide(p.ctx(), text, &font, max_w);
    p.text(pos, align, shown, font, color)
}

#[cfg(test)]
mod elide_tests {
    use super::*;

    #[test]
    fn elided_text_fits_and_keeps_what_it_can() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let font = egui::FontId::proportional(12.0);
        let long = "Lead vocal take 7 (comp, double-tracked)";
        let w = |s: &str| {
            ctx.fonts(|f| {
                f.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
        };
        assert_eq!(elide(&ctx, "Vox", &font, 200.0), "Vox");
        for max in [0.0, 5.0, 20.0, 60.0, 100.0, 150.0, 400.0] {
            let e = elide(&ctx, long, &font, max);
            assert!(w(&e) <= max + 0.01, "{e:?} is wider than {max}");
            assert!(e.is_empty() || e == long || e.ends_with('…'), "{e:?}");
        }
        assert!(elide(&ctx, long, &font, 100.0).starts_with("Lead"));
        assert_eq!(
            elide(&ctx, "Ünïcødé names", &font, 30.0).chars().last(),
            Some('…')
        );
    }
}

/// Lets an upright mouse wheel turn the sideways scroll area whose content
/// `ui` is (call it first thing inside the area's closure): while the
/// pointer is over the area, on its layer, an upright scroll with no
/// sideways part becomes a sideways one. It works on the smoothed delta,
/// so the whole notch arrives over the frames egui spreads it across and
/// none of it is left to scroll whatever lies around the area.
pub fn wheel_turns_sideways(ui: &egui::Ui) {
    if !ui.rect_contains_pointer(ui.clip_rect()) {
        return;
    }
    ui.ctx().input_mut(|i| {
        let d = i.smooth_scroll_delta;
        if d.x.abs() < 0.5 && d.y != 0.0 {
            i.smooth_scroll_delta = Vec2::new(d.x + d.y, 0.0);
        }
    });
}
