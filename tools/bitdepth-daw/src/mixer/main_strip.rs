//! The Main strip, pinned at the right: the output device, the safety
//! limiter, the main level and its meter.

use eframe::egui::{self, pos2, Align, Align2, Layout, Rect, Vec2};

use super::controls::*;
use super::{Ctx, MeterKey, Mixer, Sections};
use crate::channel_strip::ChannelTarget;
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets::{rule, Falling};

impl Mixer {
    pub(super) fn main_strip(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        sec: Sections,
        s: &Snapshot,
        st: &Shared,
        cx: &Ctx,
    ) {
        ui.painter().rect_filled(rect, 0.0, PANEL);
        ui.painter().text(
            rect.min + Vec2::new(5.0, 4.0),
            Align2::LEFT_TOP,
            "Main",
            sans(CONTROL),
            FG,
        );
        let button = Rect::from_min_size(
            pos2(rect.right() - 39., rect.top() + 2.),
            Vec2::new(37., 17.),
        );
        if ui.put(button, egui::Button::new("Strip")).clicked() {
            studio::show_strip(st, Some(ChannelTarget::Main));
        }
        if let Some(io) = sec.io {
            let mut c = ui.child_ui(
                io.shrink2(Vec2::new(6.0, 6.0)),
                Layout::top_down(Align::Min),
            );
            c.spacing_mut().item_spacing.y = 2.0;
            heading(&mut c, "Main Out");
            fixed_combo(&mut c, "main-out", io.width() - 28.0, cx.output);
            rule(ui.painter(), io.left_bottom(), io.right_bottom());
        }
        if let Some(ins) = sec.inserts {
            self.limiter(ui, ins, s, st);
            rule(ui.painter(), ins.left_bottom(), ins.right_bottom());
        }
        if let Some(sends) = sec.sends {
            rule(ui.painter(), sends.left_bottom(), sends.right_bottom());
        }
        if let Some(mix) = sec.mix {
            let mut sub = ui.child_ui(mix, *ui.layout());
            sub.set_clip_rect(ui.clip_rect().intersect(mix));
            let ui = &mut sub;
            let level = self.meter(MeterKey::Main, cx.meters.main, ui.input(|i| i.time));
            let inner = mix.shrink2(Vec2::new(6.0, 8.0));
            let left = Rect::from_min_size(inner.min, Vec2::new(48.0, inner.height()));
            let right = Rect::from_min_max(pos2(left.right() + 4.0, inner.top()), inner.max);
            let mut vol = s.main_db;
            if db_box(
                ui,
                Rect::from_min_size(left.min, Vec2::new(48.0, 18.0)),
                &mut vol,
            ) {
                studio::set_main_volume(st, vol);
            }
            // The badge sits low, but never over the level box above it;
            // with no room between them it is left out.
            let y = (left.bottom() - 57.0).max(left.top() + 18.0 + 4.0 + 15.0);
            let label = Rect::from_center_size(pos2(left.center().x, y), Vec2::new(40.0, 30.0));
            if label.bottom() <= left.bottom() {
                ui.painter().rect_filled(label, 2.0, LIT);
                ui.painter().text(
                    label.center(),
                    Align2::CENTER_CENTER,
                    "Main",
                    sans(TITLE),
                    GROUND,
                );
            }
            let mut vol = s.main_db;
            if fader(ui, right, level, &mut vol, false) {
                studio::set_main_volume(st, vol);
            }
        }
    }

    /// The main limiter: Limit on/off and the gain it is taking off now
    /// (held at its deepest, falling back 20 dB/s).
    fn limiter(&mut self, ui: &mut egui::Ui, area: Rect, s: &Snapshot, st: &Shared) {
        let m = s.main_strip;
        let now = ui.input(|i| i.time);
        let taken = crate::channel_strip::take_main_reduction();
        let rest = Falling {
            value: 0.0,
            at: now,
        };
        let held = self.meters.entry(MeterKey::MainGr).or_insert(rest);
        let held = held.show(taken, now, 20.0);
        let shown = if m.limiter { held } else { 0.0 };
        let mut c = ui.child_ui(
            area.shrink2(Vec2::new(6.0, 6.0)),
            Layout::top_down(Align::Min),
        );
        c.spacing_mut().item_spacing.y = 2.0;
        heading(&mut c, "Limiter");
        c.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let tip = format!(
                "Safety limiter on the main output: nothing leaves above {:.1} dB true peak",
                m.ceiling_db
            );
            if toggle(ui, "Limit", m.limiter).on_hover_text(tip).clicked() {
                studio::set_main_limiter(st, Some(!m.limiter), None);
            }
            let text = if !m.limiter {
                "off".to_string()
            } else if shown >= 0.05 {
                format!("−{shown:.1} dB")
            } else {
                "0.0 dB".to_string()
            };
            ui.label(
                egui::RichText::new(text)
                    .size(SMALL)
                    .color(if shown >= 0.05 { AMBER } else { DIM }),
            )
            .on_hover_text("Gain the limiter is taking off");
        });
        // Keep the reading moving while the limiter works, at the window's
        // active rate: an immediate repaint here drew every frame the
        // display allowed (61 fps vs 32) through any loud passage.
        if m.limiter && shown > 0.0 {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
}
