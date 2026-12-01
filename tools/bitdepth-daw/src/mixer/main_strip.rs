//! The Main strip, pinned at the right: the output device, the main
//! level and its meter.

use eframe::egui::{self, pos2, Align, Align2, FontId, Layout, Rect, Stroke, Vec2};

use super::controls::*;
use super::{Ctx, Mixer, Sections};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

impl Mixer {
    pub(super) fn main_strip(&mut self, ui: &mut egui::Ui, rect: Rect, sec: Sections, s: &Snapshot, st: &Shared, cx: &Ctx) {
        ui.painter().rect_filled(rect, 0.0, PANEL);
        ui.painter().text(rect.min + Vec2::new(5.0, 4.0), Align2::LEFT_TOP, "Main", FontId::proportional(11.5), FG);
        let button=Rect::from_min_size(pos2(rect.right()-39.,rect.top()+2.),Vec2::new(37.,17.));
        if ui.put(button,egui::Button::new("Strip")).clicked(){studio::show_strip(st,Some(u32::MAX));}
        if let Some(io) = sec.io {
            let mut c = ui.child_ui(io.shrink2(Vec2::new(6.0, 6.0)), Layout::top_down(Align::Min));
            c.spacing_mut().item_spacing.y = 2.0;
            heading(&mut c, "Main Out");
            fixed_combo(&mut c, "main-out", io.width() - 28.0, cx.output);
            ui.painter().line_segment([io.left_bottom(), io.right_bottom()], Stroke::new(1.0, LINE));
        }
        if let Some(ins) = sec.inserts {
            ui.painter().line_segment([ins.left_bottom(), ins.right_bottom()], Stroke::new(1.0, LINE));
        }
        if let Some(sends) = sec.sends {
            ui.painter().line_segment([sends.left_bottom(), sends.right_bottom()], Stroke::new(1.0, LINE));
        }
        if let Some(mix) = sec.mix {
            let level = self.meter(u32::MAX, cx.meters.main, ui.input(|i| i.time));
            let inner = mix.shrink2(Vec2::new(6.0, 8.0));
            let left = Rect::from_min_size(inner.min, Vec2::new(48.0, inner.height()));
            let right = Rect::from_min_max(pos2(left.right() + 4.0, inner.top()), inner.max);
            let mut vol = s.main_db;
            if db_box(ui, Rect::from_min_size(left.min, Vec2::new(48.0, 18.0)), &mut vol) {
                studio::set_main_volume(st, vol);
            }
            let label = Rect::from_center_size(pos2(left.center().x, left.bottom() - 57.0), Vec2::new(40.0, 30.0));
            ui.painter().rect_filled(label, 2.0, LIT);
            ui.painter().text(label.center(), Align2::CENTER_CENTER, "Main", FontId::proportional(12.0), GROUND);
            let mut vol = s.main_db;
            if fader(ui, right, level, &mut vol, false) {
                studio::set_main_volume(st, vol);
            }
        }
    }
}
