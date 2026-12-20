//! A group track's lane: a summary of what its tracks play (one thin bar
//! per clip, a row per track, in each track's colour), drawn only where
//! the lane is on screen; and the indent guides of grouped headers.

use eframe::egui::{self, pos2, Painter, Rect};

use super::view::View;
use crate::session::groups::Node;
use crate::session::Track;
use crate::theme::*;

/// The clips of `tracks` (a group's descendants, with their `nodes`) in
/// `lane`, culled to the part of the song on screen.
pub fn clips(ui: &egui::Ui, lane: Rect, view: &View, tracks: &[Track], nodes: &[Node]) {
    let rows: Vec<usize> = (0..tracks.len())
        .filter(|&i| !tracks[i].is_group())
        .collect();
    if rows.is_empty() {
        return;
    }
    let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(lane));
    let area = lane.shrink2(egui::vec2(0.0, 4.0));
    let row_h = (area.height() / rows.len() as f32).clamp(1.0, 8.0);
    let (from, to) = (view.beat_of_x(lane.left()), view.beat_of_x(lane.right()));
    let tempo = view.tempo;
    for (n, &i) in rows.iter().enumerate() {
        let t = &tracks[i];
        let top = area.top() + n as f32 * row_h;
        if top > area.bottom() {
            break;
        }
        let col = tree_color(t, &nodes[i]).gamma_multiply(if t.mute { 0.3 } else { 0.8 });
        for c in t
            .clips
            .iter()
            .filter(|c| c.end(tempo) > from && c.start < to)
        {
            let r = Rect::from_min_max(
                pos2(view.x_of_beat(c.start), top),
                pos2(
                    view.x_of_beat(c.end(tempo))
                        .max(view.x_of_beat(c.start) + 1.0),
                    top + (row_h - 1.0).max(1.0),
                ),
            );
            p.rect_filled(r, 1.0, col);
        }
    }
}

/// The indent left of track `i`'s header: a guide in each enclosing
/// group's colour, `step` apart.
pub fn indent(p: &Painter, head: Rect, tracks: &[Track], nodes: &[Node], i: usize, step: f32) {
    let node = &nodes[i];
    p.rect_filled(
        Rect::from_min_max(
            head.min,
            pos2(head.left() + step * node.depth as f32, head.bottom()),
        ),
        0.0,
        PANEL,
    );
    let mut at = node.parent;
    let mut level = node.depth;
    while let Some(g) = at {
        level -= 1;
        let x = head.left() + step * level as f32 + step / 2.0;
        let col = tree_color(&tracks[g], &nodes[g]).gamma_multiply(0.6);
        p.line_segment(
            [pos2(x, head.top()), pos2(x, head.bottom())],
            egui::Stroke::new(2.0_f32, col),
        );
        at = nodes[g].parent;
    }
}
