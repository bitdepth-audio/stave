//! A strip's Inserts section, as on a LUNA or Ableton channel: one slot
//! per plugin (its power light bypasses it, its name opens it in the
//! effects editor, × removes it, and its latency shows at the right when
//! it reports any), "+" to add one from a picker that lists Bitdepth's
//! plugins first, and Print to record through the chain.

use eframe::egui::{self, pos2, Align2, FontId, Rect, RichText, Sense, Stroke, Vec2};

use super::controls::{toggle, SMALL};
use super::{Detail, Mixer};
use crate::session::{Kind, Track};
use crate::studio::{self, Installed, Shared};
use crate::theme::*;

pub const ROW: f32 = 20.0;
pub const HEAD: f32 = 22.0;

/// The add-plugin picker: which track it adds to, where it opened, the
/// search text, and the installed plugins (read when it opens).
pub struct Picker {
    track: u32,
    at: egui::Pos2,
    search: String,
    list: Vec<Installed>,
    /// Opened this frame: the click that opened it must not also close it.
    opening: bool,
}

impl Mixer {
    /// `t`'s insert slots in `area`; `focused` is the insert the dock shows.
    pub(super) fn inserts(&mut self, ui: &mut egui::Ui, area: Rect, t: &Track, st: &Shared) {
        let p = ui.painter().clone();
        p.text(
            area.left_top() + Vec2::new(6.0, 5.0),
            Align2::LEFT_TOP,
            "Inserts",
            FontId::proportional(SMALL),
            DIM,
        );
        if t.kind == Kind::Audio {
            let r = Rect::from_min_size(
                pos2(area.right() - 42.0, area.top() + 2.0),
                Vec2::new(38.0, 17.0),
            );
            let mut c = ui.child_ui(r, egui::Layout::right_to_left(egui::Align::Center));
            if toggle(&mut c, "Print", t.print)
                .on_hover_text("Record through the plugins (print them into the take)")
                .clicked()
            {
                studio::set_print(st, t.id, !t.print);
            }
        }
        let mut y = area.top() + HEAD;
        for ins in &t.inserts {
            let row = Rect::from_min_size(
                pos2(area.left() + 4.0, y),
                Vec2::new(area.width() - 8.0, ROW - 2.0),
            );
            let hover = ui.rect_contains_pointer(row);
            let focused = self.focus == Some(ins.uid);
            p.rect_filled(
                row,
                3.0,
                if focused {
                    RAISE
                } else {
                    GROUND.gamma_multiply(0.6)
                },
            );
            // Power light: lit while the plugin is in the path.
            let power =
                Rect::from_center_size(pos2(row.left() + 9.0, row.center().y), Vec2::splat(12.0));
            let pr = ui
                .interact(power, ui.id().with(("power", ins.uid)), Sense::click())
                .on_hover_text(if ins.bypass { "Turn on" } else { "Bypass" });
            p.circle_filled(power.center(), 3.5, if ins.bypass { LINE } else { AMBER });
            if pr.clicked() {
                studio::toggle_bypass(st, ins.uid);
            }
            // Its reported latency (what delay compensation adds), when it has any.
            let latency = self.latency.get(&ins.uid).copied().filter(|l| *l > 0);
            let lat_w = if latency.is_some() { 30.0 } else { 0.0 };
            let name_r = Rect::from_min_max(
                pos2(power.right() + 2.0, row.top()),
                pos2(row.right() - 14.0 - lat_w, row.bottom()),
            );
            let nr = ui
                .interact(name_r, ui.id().with(("ins", ins.uid)), Sense::click())
                .on_hover_text(format!("{} — {} (open Effects)", ins.name, ins.vendor));
            if let Some(frames) = latency {
                let lat_r = Rect::from_min_max(
                    pos2(name_r.right(), row.top()),
                    pos2(row.right() - 14.0, row.bottom()),
                );
                ui.interact(lat_r, ui.id().with(("lat", ins.uid)), Sense::hover())
                    .on_hover_text(latency_text(frames, self.rate));
                p.text(
                    lat_r.right_center(),
                    Align2::RIGHT_CENTER,
                    short_frames(frames),
                    FontId::monospace(9.0),
                    if frames >= 1024 { AMBER } else { DIM },
                );
            }
            let blocked = self.blocked.contains(&ins.plugin);
            let ink = if blocked || self.uncarried.contains_key(&ins.uid) {
                RED.gamma_multiply(0.7)
            } else if ins.bypass {
                DIM
            } else {
                FG
            };
            let lost = self.uncarried.get(&ins.uid).copied();
            let label = if blocked {
                format!("{} (off)", ins.name)
            } else if lost.is_some() {
                format!("{} ⚠", ins.name)
            } else {
                ins.name.clone()
            };
            if let Some(n) = lost {
                nr.clone().on_hover_text(format!(
                    "This plugin takes no per-note expression and no MIDI: {n} pitch, timbre or pressure moves could not reach it (its notes still play)."
                ));
            }
            p.with_clip_rect(name_r).text(
                name_r.left_center(),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.0),
                ink,
            );
            if blocked {
                let r = nr.clone().on_hover_text("This plugin crashed Bitdepth while loading, so safe mode keeps it off. Click to try loading it again.");
                if r.clicked() {
                    studio::allow_plugin(st, &ins.plugin);
                }
            } else if nr.double_clicked() {
                self.focus = Some(ins.uid);
                self.detail = super::Detail::Devices;
                self.expand = Some(ins.uid);
            } else if nr.clicked() {
                self.focus = Some(ins.uid);
                studio::select(st, t.id);
                self.detail = Detail::Effects;
            }
            if hover {
                let x = Rect::from_center_size(
                    pos2(row.right() - 7.0, row.center().y),
                    Vec2::splat(12.0),
                );
                let xr = ui
                    .interact(x, ui.id().with(("del", ins.uid)), Sense::click())
                    .on_hover_text("Remove");
                let (c, k, ink) = (x.center(), 3.5, if xr.hovered() { RED } else { DIM });
                p.line_segment(
                    [c + Vec2::new(-k, -k), c + Vec2::new(k, k)],
                    Stroke::new(1.3, ink),
                );
                p.line_segment(
                    [c + Vec2::new(-k, k), c + Vec2::new(k, -k)],
                    Stroke::new(1.3, ink),
                );
                if xr.clicked() {
                    studio::remove_insert(st, ins.uid);
                }
            }
            y += ROW;
        }
        // The add slot.
        let add = Rect::from_min_size(
            pos2(area.left() + 4.0, y),
            Vec2::new(area.width() - 8.0, ROW - 2.0),
        );
        let ar = ui
            .interact(add, ui.id().with(("add", t.id)), Sense::click())
            .on_hover_text("Add a plugin");
        p.rect_stroke(
            add,
            3.0,
            Stroke::new(1.0, if ar.hovered() { DIM } else { LINE }),
        );
        p.text(
            add.center(),
            Align2::CENTER_CENTER,
            "+",
            FontId::proportional(13.0),
            if ar.hovered() { FG } else { DIM },
        );
        if ar.clicked() {
            self.pick_insert(st, t.id, add.left_bottom());
        }
        p.line_segment(
            [area.left_bottom(), area.right_bottom()],
            Stroke::new(1.0, LINE),
        );
    }

    pub(super) fn pick_insert(&mut self, st: &Shared, track: u32, at: egui::Pos2) {
        self.picker = Some(Picker {
            track,
            at,
            search: String::new(),
            list: studio::installed(st),
            opening: true,
        });
    }

    /// The open picker, over everything.
    pub fn picker(&mut self, ctx: &egui::Context, st: &Shared) {
        let Some(pk) = self.picker.as_mut() else {
            return;
        };
        let mut chosen = None;
        let mut close = false;
        // Below the + if it fits, else above it, always inside the window.
        const HEIGHT: f32 = 420.0;
        let screen = ctx.screen_rect();
        let y = if pk.at.y + HEIGHT <= screen.bottom() {
            pk.at.y
        } else {
            (pk.at.y - HEIGHT - 22.0).max(screen.top() + 8.0)
        };
        let x = pk.at.x.min(screen.right() - 348.0).max(screen.left() + 8.0);
        let area = egui::Area::new(egui::Id::new("plugin-picker"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).fill(PANEL).show(ui, |ui| {
                    ui.set_width(340.0);
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut pk.search)
                            .hint_text("Search plugins, or a kind: reverb, delay, amp…")
                            .desired_width(328.0),
                    );
                    search.request_focus();
                    let q = pk.search.to_lowercase();
                    let about = |p: &Installed| -> (String, String) {
                        match p
                            .bitdepth
                            .then(|| crate::plugin_blurbs::blurb(&p.name))
                            .flatten()
                        {
                            Some((kind, line)) => (kind.to_string(), line.to_string()),
                            None => {
                                let kind = if p.instrument { "Instrument" } else { "Effect" };
                                (
                                    kind.to_string(),
                                    format!(
                                        "{} · {}",
                                        if p.vendor.is_empty() {
                                            "Unknown maker"
                                        } else {
                                            &p.vendor
                                        },
                                        p.format
                                    ),
                                )
                            }
                        }
                    };
                    let hits: Vec<&Installed> = pk
                        .list
                        .iter()
                        .filter(|p| {
                            let (kind, line) = about(p);
                            q.is_empty()
                                || [&p.name, &p.vendor, &kind, &line]
                                    .iter()
                                    .any(|t| t.to_lowercase().contains(&q))
                        })
                        .collect();
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .show(ui, |ui| {
                            let mut heading = None;
                            for p in hits {
                                let group = if p.bitdepth {
                                    "BITDEPTH"
                                } else {
                                    "ALL PLUGINS"
                                };
                                if heading != Some(group) {
                                    heading = Some(group);
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(group)
                                            .size(SMALL)
                                            .strong()
                                            .color(if p.bitdepth { AMBER } else { DIM }),
                                    );
                                }
                                // Name and kind on the first line, what it is under it.
                                let (kind, line) = about(p);
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    &p.name,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(13.0),
                                        color: FG,
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    &format!("   {kind}"),
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(SMALL),
                                        color: if p.bitdepth { TEAL } else { DIM },
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    &format!("\n{line}"),
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(SMALL),
                                        color: DIM,
                                        ..Default::default()
                                    },
                                );
                                job.wrap.max_width = 324.0;
                                if ui
                                    .add(egui::SelectableLabel::new(false, job))
                                    .on_hover_text(&line)
                                    .clicked()
                                {
                                    chosen = Some(p.id.clone());
                                }
                            }
                        });
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        close = true;
                    }
                });
            });
        // A click outside closes it (not the click that just opened it).
        if !std::mem::take(&mut pk.opening) && area.response.clicked_elsewhere() {
            close = true;
        }
        if let Some(id) = chosen {
            let track = pk.track;
            self.picker = None;
            match studio::add_insert(st, track, &id) {
                Ok(uid) => {
                    self.focus = Some(uid);
                    studio::select(st, track);
                    self.detail = Detail::Effects;
                }
                Err(e) => self.error = Some(e),
            }
        } else if close {
            self.picker = None;
        }
    }
}

/// Frames, short enough for an insert row: "64", "2047", "12k".
fn short_frames(frames: u32) -> String {
    if frames < 10_000 {
        frames.to_string()
    } else {
        format!("{}k", frames / 1000)
    }
}

/// The hover text for an insert's latency: frames and milliseconds.
pub fn latency_text(frames: u32, rate: f64) -> String {
    format!(
        "Latency: {frames} samples ({:.1} ms), compensated",
        f64::from(frames) / rate.max(1.0) * 1000.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_reads_in_samples_and_milliseconds() {
        assert_eq!(short_frames(2047), "2047");
        assert_eq!(short_frames(48_000), "48k");
        assert_eq!(
            latency_text(2047, 48_000.0),
            "Latency: 2047 samples (42.6 ms), compensated"
        );
    }
}
