//! The timeline under everything in the arrangement: the musical grid,
//! the bar ruler (click to set the start marker; the loop brace above it
//! drags to move or resize the loop and clicks to switch it), the
//! playhead, and clip waveforms.

use eframe::egui::{self, pos2, Color32, FontId, Rect, Sense, Shape, Stroke, Vec2};

use super::view::View;
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

/// The loop brace's height at the top of the ruler.
const BRACE_H: f32 = 8.0;
/// Grab distance for a brace end, px.
const EDGE: f32 = 6.0;

/// A clip's waveform: `peaks` spread over `secs` seconds from `at`.
#[allow(clippy::too_many_arguments)]
pub fn draw_wave(
    p: &egui::Painter,
    lane: Rect,
    view: &View,
    peaks: &[f32],
    at: f64,
    secs: f64,
    col: Color32,
) {
    let (x0, x1) = (view.x_of_sec(at), view.x_of_sec(at + secs));
    let clip = Rect::from_min_max(pos2(x0, lane.top() + 6.0), pos2(x1, lane.bottom() - 6.0));
    let p = p.with_clip_rect(lane);
    p.rect_filled(clip, 3.0, col.gamma_multiply(0.10));
    let (mid, half) = (lane.center().y, lane.height() / 2.0 - 8.0);
    let n = peaks.len().max(1);
    // Each take is drawn scaled to its own peak (up to 24 dB), so quiet takes still read.
    let top = peaks.iter().fold(0.0f32, |m, v| m.max(*v));
    let gain = if top > 0.0 {
        (0.9 / top).min(16.0)
    } else {
        1.0
    };
    let w = (x1 - x0) / n as f32;
    for (i, v) in peaks.iter().enumerate() {
        let x = x0 + i as f32 * w;
        if x < lane.left() - w || x > lane.right() {
            continue;
        }
        let h = (v * gain).min(1.0) * half;
        p.line_segment(
            [pos2(x, mid - h.max(0.5)), pos2(x, mid + h.max(0.5))],
            Stroke::new(w.max(1.0), col),
        );
    }
}

/// The musical grid over the lane area (bar lines bright, grid lines
/// faint; bars only when crowded), the loop region and the playhead.
pub fn draw_grid(p: &egui::Painter, area: Rect, view: &View, s: &Snapshot) {
    p.rect_filled(area, 0.0, GROUND);
    let t = &s.transport;
    if t.looping {
        let (a, b) = (
            view.x_of_beat(t.loop_start),
            view.x_of_beat(t.loop_start + t.loop_len),
        );
        p.rect_filled(
            Rect::from_x_y_ranges(a.max(area.left())..=b.min(area.right()), area.y_range()),
            0.0,
            AMBER.gamma_multiply(0.04),
        );
    }
    let (bar_s, grid_s) = (t.bar_seconds(), view.grid * 60.0 / t.tempo);
    let px = |sec: f64| (sec / view.span) as f32 * view.width;
    let step = if px(grid_s) >= 6.0 { grid_s } else { bar_s };
    if px(step) >= 4.0 {
        let mut i = (view.start / step).floor() as u64;
        loop {
            let sec = i as f64 * step;
            if sec > view.start + view.span {
                break;
            }
            let on_bar = ((sec / bar_s) - (sec / bar_s).round()).abs() < 1e-6;
            let x = view.x_of_sec(sec);
            p.line_segment(
                [pos2(x, area.top()), pos2(x, area.bottom())],
                Stroke::new(
                    1.0,
                    if on_bar {
                        Color32::from_rgb(30, 38, 55)
                    } else {
                        Color32::from_rgb(16, 21, 30)
                    },
                ),
            );
            i += 1;
        }
    }
    let x = view.x_of_sec(s.position);
    if (area.left()..=area.right()).contains(&x) {
        p.line_segment(
            [pos2(x, area.top()), pos2(x, area.bottom())],
            Stroke::new(
                1.5,
                if s.activity.is_transport() {
                    AMBER
                } else {
                    DIM
                },
            ),
        );
    }
}

/// Bar numbers (every bar, or every 2/4/8… when crowded), the loop brace
/// and the playhead marker; clicks set the start marker or edit the loop.
pub fn ruler(ui: &mut egui::Ui, ruler: Rect, view: &View, s: &Snapshot, st: &Shared) {
    let p = ui.painter_at(ruler);
    p.rect_filled(ruler, 0.0, PANEL);
    p.line_segment(
        [ruler.left_bottom(), ruler.right_bottom()],
        Stroke::new(1.0, LINE),
    );
    let t = &s.transport;
    let bar_s = t.bar_seconds();
    let bar_px = (bar_s / view.span) as f32 * view.width;
    if !bar_px.is_finite() || bar_px <= 0.0 {
        return;
    }
    let mut every = 1u64;
    while bar_px * every as f32 <= 28.0 {
        every *= 2;
    }
    let first = (view.start / bar_s).floor() as u64;
    let mut bar = first;
    while bar as f64 * bar_s <= view.start + view.span {
        let bx = view.x_of_sec(bar as f64 * bar_s);
        if bar % every == 0 {
            p.line_segment(
                [pos2(bx, ruler.bottom() - 7.0), pos2(bx, ruler.bottom())],
                Stroke::new(1.0, DIM),
            );
            p.text(
                pos2(bx + 3.0, ruler.center().y + 2.0),
                egui::Align2::LEFT_CENTER,
                (bar + 1).to_string(),
                FontId::monospace(10.5),
                DIM,
            );
        }
        bar += 1;
    }

    // The loop brace.
    let brace = Rect::from_x_y_ranges(
        view.x_of_beat(t.loop_start)..=view.x_of_beat(t.loop_start + t.loop_len),
        ruler.top() + 1.0..=ruler.top() + 1.0 + BRACE_H,
    );
    let col = if t.looping {
        AMBER
    } else {
        DIM.gamma_multiply(0.6)
    };
    p.rect_filled(
        brace,
        2.0,
        col.gamma_multiply(if t.looping { 0.85 } else { 0.5 }),
    );
    let grab = ui
        .interact(
            brace.expand2(Vec2::new(EDGE, 2.0)),
            ui.id().with("loop-brace"),
            Sense::click_and_drag(),
        )
        .on_hover_text("Loop: drag to move, drag an end to resize, click to switch on/off");
    if grab.clicked() {
        let _ = studio::set_transport(st, |t| t.looping = !t.looping);
    }
    if grab.drag_started() {
        let x = grab.interact_pointer_pos().map_or(0.0, |p| p.x);
        let part = if (x - brace.left()).abs() <= EDGE {
            0
        } else if (x - brace.right()).abs() <= EDGE {
            2
        } else {
            1
        };
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                ui.id().with("loop-part"),
                (part, t.loop_start, t.loop_len, x),
            )
        });
    }
    if grab.dragged() {
        let saved: Option<(u8, f64, f64, f32)> =
            ui.ctx().data(|d| d.get_temp(ui.id().with("loop-part")));
        if let (Some((part, start, len, x0)), Some(p)) = (saved, grab.interact_pointer_pos()) {
            // How far the pointer moved, in beats, on the grid.
            let d = view.snap(f64::from(p.x - x0) * view.beats_per_px());
            let (ns, nl) = match part {
                0 => {
                    // A loop shorter than the grid cannot clamp (its bounds cross).
                    let ns = (start + d).min(start + len - view.grid).max(0.0);
                    (ns, start + len - ns)
                }
                2 => (start, (len + d).max(view.grid)),
                _ => ((start + d).max(0.0), len),
            };
            let _ = studio::set_transport(st, |t| {
                t.loop_start = ns;
                t.loop_len = nl;
            });
        }
    }

    // Click below the brace: set the start marker (jumps there while playing).
    let lower = Rect::from_min_max(pos2(ruler.left(), brace.bottom() + 1.0), ruler.max);
    let click = ui
        .interact(lower, ui.id().with("ruler-locate"), Sense::click())
        .on_hover_text("Click to start from here");
    if let Some(p) = click.interact_pointer_pos().filter(|_| click.clicked()) {
        studio::set_start(st, view.snap(view.beat_of_x(p.x)));
    }

    let px = view.x_of_sec(s.position);
    if (ruler.left()..=ruler.right()).contains(&px) {
        let c = if s.activity.is_transport() {
            AMBER
        } else {
            DIM
        };
        p.add(Shape::convex_polygon(
            vec![
                pos2(px - 5.0, ruler.top() + 3.0 + BRACE_H),
                pos2(px + 5.0, ruler.top() + 3.0 + BRACE_H),
                pos2(px, ruler.bottom() - 2.0),
            ],
            c,
            Stroke::NONE,
        ));
    }
}
