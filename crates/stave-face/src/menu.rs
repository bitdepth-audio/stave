//! Dropdown menus: the list a preset window or a stepper's readout opens
//! when clicked. The runtime holds at most one open menu; it draws over
//! every part, takes the next click (a row chooses, anywhere else
//! closes), follows the pointer for its highlight, and closes on Escape.

use std::string::String;
use std::vec::Vec;

use stave_core::{Controller, Normalized};
use stave_ui::layout::Rect;
use stave_ui::scene::{pt, Pt, Scene, Stroke};
use stave_ui::style::Color;

use crate::part::{step_of, step_value, MenuList};
use crate::parts::rrect_path;
use crate::theme::Theme;

const ROW_H: f64 = 22.0;
const PAD: f64 = 5.0;
/// Rows per column before the list wraps into another column.
const MAX_ROWS: usize = 16;

/// An open dropdown: what it lists, the control it hangs from, and the
/// row under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub list: MenuList,
    pub anchor: Rect,
    pub hover: Option<usize>,
}

fn color(c: Color, a: f64) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a * a)
}

impl Menu {
    pub fn new(list: MenuList, anchor: Rect) -> Self {
        Menu {
            list,
            anchor,
            hover: None,
        }
    }

    /// The choices, as shown.
    pub fn labels(&self, c: &dyn Controller) -> Vec<String> {
        match self.list {
            MenuList::Presets => c.presets().iter().map(|p| p.name.to_uppercase()).collect(),
            MenuList::Steps(bind) => {
                let n = c.steps(bind.id).max(1);
                (0..n)
                    .map(|i| {
                        c.step_name(bind.id, i)
                            .map_or_else(|| format!("{}", i + 1), String::from)
                            .to_uppercase()
                    })
                    .collect()
            }
            MenuList::Named(bind, labels) => {
                let mut names = (labels.0)();
                names.truncate(c.steps(bind.id) as usize);
                names
            }
        }
    }

    /// The row that is chosen now.
    pub fn current(&self, c: &dyn Controller) -> Option<usize> {
        match self.list {
            MenuList::Presets => c.preset(),
            MenuList::Steps(bind) => {
                Some(step_of(c.normalized(bind.id), c.steps(bind.id).max(1)) as usize)
            }
            MenuList::Named(bind, _) => {
                Some(step_of(c.normalized(bind.id), c.steps(bind.id).max(1)) as usize)
            }
        }
    }

    /// Every row's rectangle: under the anchor if the list fits below
    /// it, else above; long lists wrap into columns.
    pub fn rows(&self, c: &dyn Controller, th: &Theme, face: (f64, f64)) -> Vec<Rect> {
        let labels = self.labels(c);
        let n = labels.len();
        if n == 0 {
            return Vec::new();
        }
        let per = n.min(MAX_ROWS);
        let cols = n.div_ceil(per);
        let widest = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f64;
        let col_w = (widest * th.typography.value_size * 0.66 + 34.0).max(self.anchor.w);
        let h = per as f64 * ROW_H + 2.0 * PAD;
        let w = cols as f64 * col_w + 2.0 * PAD;
        let below = self.anchor.y + self.anchor.h + 4.0;
        let y = if below + h <= face.1 - 4.0 {
            below
        } else {
            (self.anchor.y - 4.0 - h).max(4.0)
        };
        let x = self.anchor.x.min(face.0 - w - 4.0).max(4.0);
        (0..n)
            .map(|i| Rect {
                x: x + PAD + (i / per) as f64 * col_w,
                y: y + PAD + (i % per) as f64 * ROW_H,
                w: col_w,
                h: ROW_H,
            })
            .collect()
    }

    /// The row under `p`.
    pub fn hit(&self, c: &dyn Controller, th: &Theme, face: (f64, f64), p: Pt) -> Option<usize> {
        self.rows(c, th, face)
            .iter()
            .position(|r| p.x >= r.x && p.x < r.x + r.w && p.y >= r.y && p.y < r.y + r.h)
    }

    /// Choose row `i`: apply the preset, or set the step (one gesture).
    pub fn choose(&self, c: &dyn Controller, i: usize) {
        match self.list {
            MenuList::Presets => {
                if i < c.presets().len() {
                    c.apply_preset(i);
                }
            }
            MenuList::Steps(bind) | MenuList::Named(bind, _) => {
                let n = c.steps(bind.id).max(1);
                c.begin(bind.id);
                c.set(
                    bind.id,
                    Normalized::new(step_value((i as u32).min(n - 1), n)),
                );
                c.end(bind.id);
            }
        }
    }

    /// The list over everything: a dark glass panel with a shadow, the
    /// hovered row lit, the chosen row in the accent with a mark.
    pub fn paint(&self, c: &dyn Controller, th: &Theme, face: (f64, f64), s: &mut Scene) {
        let rows = self.rows(c, th, face);
        let (Some(first), Some(_)) = (rows.first(), rows.last()) else {
            return;
        };
        let right = rows.iter().map(|r| r.x + r.w).fold(0.0, f64::max);
        let bottom = rows.iter().map(|r| r.y + r.h).fold(0.0, f64::max);
        let frame = Rect {
            x: first.x - PAD,
            y: first.y - PAD,
            w: right - first.x + 2.0 * PAD,
            h: bottom - first.y + 2.0 * PAD,
        };
        let ink = th.palette.ink;
        s.solid(
            rrect_path(
                Rect {
                    x: frame.x + 2.0,
                    y: frame.y + 4.0,
                    ..frame
                },
                7.0,
            ),
            Color::rgba(0.0, 0.0, 0.0, 0.45),
        );
        s.solid(
            rrect_path(frame, 6.0),
            Color::rgba(0.06, 0.065, 0.075, 0.97),
        );
        s.stroke(rrect_path(frame, 6.0), Stroke::round(color(ink, 0.18), 1.0));
        let ty = &th.typography;
        let current = self.current(c);
        for (i, (r, label)) in rows.iter().zip(self.labels(c)).enumerate() {
            let chosen = current == Some(i);
            if self.hover == Some(i) {
                s.solid(
                    rrect_path(
                        Rect {
                            x: r.x + 1.0,
                            y: r.y + 1.0,
                            w: r.w - 2.0,
                            h: r.h - 2.0,
                        },
                        4.0,
                    ),
                    color(th.palette.accent, 0.22),
                );
            }
            if chosen {
                s.solid(
                    stave_ui::scene::Path::circle(pt(r.x + 10.0, r.y + r.h / 2.0), 2.6),
                    th.palette.accent,
                );
            }
            let mut font = ty.value.tracking(0.04);
            font.align = stave_ui::scene::TextAlign::Left;
            let col = if chosen { th.palette.accent } else { ink };
            s.text_in(
                pt(r.x + 20.0, r.y + r.h / 2.0 + ty.value_size * 0.36),
                label,
                ty.value_size,
                col,
                font,
            );
        }
    }
}
