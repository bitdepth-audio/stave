use crate::Instant;
use crate::{
    automation::{self, Param},
    channel_strip::{ChannelTarget, Settings, BANDS},
    studio::{self, Shared, Snapshot},
    theme::{mono, MARK},
};
use eframe::egui::{self, pos2, Align2, Color32, Sense, Stroke, Vec2};

#[derive(Default)]
pub(super) struct ChannelWindow {
    draft: Option<(ChannelTarget, Settings)>,
    last_read: Option<Instant>,
    hz: Option<f64>,
    target: Option<ChannelTarget>,
}
impl ChannelWindow {
    pub fn show(&mut self, ctx: &egui::Context, s: &Snapshot, st: &Shared) {
        let Some(target) = s.strip_view else {
            self.draft = None;
            self.target = None;
            return;
        };
        let track = target
            .track_id()
            .and_then(|id| s.tracks.iter().find(|t| t.id == id));
        if matches!(target, ChannelTarget::Track(_)) && track.is_none() {
            studio::show_strip(st, None);
            return;
        }
        let name = track.map_or("Main", |t| t.name.as_str());
        if self.target != Some(target) {
            self.last_read = None;
            self.hz = None;
            self.target = Some(target);
            self.draft = None;
        }
        if self.last_read.is_none_or(|t| t.elapsed().as_millis() >= 95) {
            self.hz = studio::strip_pitch(st).and_then(|(sr, feed)| feed.read(sr));
            self.last_read = Some(Instant::now());
        }
        let actual = track.map_or(s.main_strip.strip, |t| t.strip);
        let mut settings = self
            .draft
            .filter(|(t, _)| *t == target)
            .map_or(actual, |(_, draft)| draft);
        let mut open = true;
        egui::Window::new(format!("Channel strip · {name}"))
            .id(egui::Id::new("channel-strip-window"))
            .default_width(430.)
            .resizable(false)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Tuner");
                    if let Some(t) = track.filter(|t| t.tunes_device_input()) {
                        ui.weak(t.input.as_deref().unwrap_or("Clean input"));
                    }
                });
                gauge(ui, self.hz);
                ui.separator();
                ui.checkbox(&mut settings.eq, "Graphic EQ");
                ui.horizontal(|ui| {
                    for (i, band) in settings.bands.iter_mut().enumerate() {
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Slider::new(band, -12.0..=12.0)
                                    .vertical()
                                    .suffix(" dB")
                                    .fixed_decimals(1),
                            );
                            let hz = BANDS[i];
                            ui.label(if hz >= 1000. {
                                format!("{}k", hz / 1000.)
                            } else {
                                format!("{hz:.0} Hz")
                            });
                        });
                    }
                });
                ui.separator();
                ui.checkbox(&mut settings.comp, "Compressor");
                egui::Grid::new("compressor-settings")
                    .num_columns(2)
                    .show(ui, |ui| {
                        for (name, value, min, max, unit) in [
                            ("Threshold", &mut settings.threshold, -60., 0., " dB"),
                            ("Ratio", &mut settings.ratio, 1., 20., ":1"),
                            ("Attack", &mut settings.attack_ms, 0.5, 100., " ms"),
                            ("Release", &mut settings.release_ms, 10., 1000., " ms"),
                        ] {
                            ui.label(name);
                            ui.add(egui::Slider::new(value, min..=max).suffix(unit));
                            ui.end_row();
                        }
                    });
                ui.separator();
                let mut pan = track.map_or(s.main_strip.pan, |t| {
                    automation::pan_value(t.value(Param::Pan, s.beat))
                });
                if ui
                    .add(egui::Slider::new(&mut pan, -1.0..=1.0).text("Pan"))
                    .changed()
                {
                    match target {
                        ChannelTarget::Main => studio::set_master_pan(st, pan),
                        ChannelTarget::Track(id) => {
                            let _ =
                                studio::set_param(st, id, Param::Pan, automation::pan_norm(pan));
                        }
                    }
                }
            });
        if !open {
            studio::show_strip(st, None);
            self.draft = None;
            return;
        }
        if settings != actual {
            if ctx.input(|i| i.pointer.primary_down()) {
                self.draft = Some((target, settings));
            } else {
                self.draft = None;
                studio::set_strip(st, target, settings);
            }
        } else {
            self.draft = None;
        }
    }
}
fn gauge(ui: &mut egui::Ui, hz: Option<f64>) {
    let data = hz.map(|hz| {
        let midi = 69. + 12. * (hz / 440.).log2();
        let key = midi.round() as i32;
        let cents = (midi - f64::from(key)) * 100.;
        let names = [
            "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B",
        ];
        (
            format!(
                "{}{}   {cents:+.0} cents   {hz:.1} Hz",
                names[key.rem_euclid(12) as usize],
                key.div_euclid(12) - 1
            ),
            cents as f32,
        )
    });
    ui.label(
        data.as_ref()
            .map_or("Waiting for pitch", |(label, _)| label.as_str()),
    );
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.), Sense::hover());
    let bar = egui::Rect::from_min_max(
        pos2(rect.left() + 15., rect.top() + 4.),
        pos2(rect.right() - 15., rect.top() + 18.),
    );
    let x = |v: f32| bar.center().x + bar.width() * v.clamp(-50., 50.) / 100.;
    let p = ui.painter();
    p.rect_filled(bar, 2., Color32::from_gray(55));
    p.rect_filled(
        egui::Rect::from_min_max(pos2(x(-5.), bar.top()), pos2(x(5.), bar.bottom())),
        1.,
        Color32::from_rgb(40, 109, 68),
    );
    for cents in [-50, -25, 0, 25, 50] {
        let xx = x(cents as f32);
        p.line_segment(
            [pos2(xx, bar.bottom()), pos2(xx, bar.bottom() + 3.)],
            Stroke::new(1_f32, Color32::GRAY),
        );
        p.text(
            pos2(xx, bar.bottom() + 4.),
            Align2::CENTER_TOP,
            format!("{cents:+}"),
            mono(MARK),
            Color32::LIGHT_GRAY,
        );
    }
    if let Some((_, cents)) = data {
        let xx = x(cents);
        p.line_segment(
            [pos2(xx, bar.top() - 3.), pos2(xx, bar.bottom() + 2.)],
            Stroke::new(
                3_f32,
                if cents.abs() <= 5. {
                    Color32::LIGHT_GREEN
                } else {
                    Color32::GOLD
                },
            ),
        );
    }
}
