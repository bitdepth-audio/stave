//! The mixer, docked under the arrangement as in Ableton: a slim bar
//! (messages on the left; I/O, Sends and Mixer section toggles on the
//! right) over one strip per track (a folded group's tracks hidden), then
//! the return tracks, then Main.
//! The panel's top edge drags to resize it; the mix section (faders)
//! takes whatever height the I/O and Sends sections leave.

mod channel;
pub(crate) mod controls;
mod effects;
#[cfg(test)]
mod effects_test;
mod inserts;
mod main_strip;
pub(crate) mod plugin_outputs;
mod strip;

use std::collections::HashMap;

use eframe::egui::{self, pos2, Align, Layout, Rect, RichText, Sense, Vec2};

use crate::keys::{Command, Keymap};
use crate::studio::{Meters, Shared, Snapshot};
use crate::theme::*;
use crate::widgets::{self, rule, Falling};
use controls::toggle;

pub const BAR_H: f32 = 22.0;
const STRIP_HEADER_H: f32 = 21.0;
const IO_H: f32 = 150.0;
/// The sends section: a heading plus one knob row per return.
/// A row of send knobs (knob over its return's letter), and how many fit.
const SEND_ROW: f32 = 36.0;
const SENDS_PER_ROW: usize = 4;
const SEND_HEAD: f32 = 20.0;
/// The faders want at least this much to be usable.
const MIX_MIN: f32 = 132.0;
const MIX_DEFAULT: f32 = 214.0;
const STRIP_W: f32 = 112.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Mixer,
    Effects,
    Devices,
    Clip,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum MeterKey {
    Track(u32),
    Main,
    MainGr,
}

pub struct Mixer {
    channel: channel::ChannelWindow,
    pub show_io: bool,
    pub show_inserts: bool,
    pub show_sends: bool,
    pub show_mix: bool,
    pub detail: Detail,
    /// The selected insert within the current track.
    pub focus: Option<u32>,
    /// An insert asked for at full size (taken by the dock).
    pub expand: Option<u32>,
    picker: Option<inserts::Picker>,
    /// What a control refused since the mixer was last drawn.
    error: Option<String>,
    /// Plugins safe mode keeps off (from the last snapshot).
    blocked: Vec<String>,
    /// The Effects view's parameter filter (empty: grouped sections).
    pub param_filter: String,
    /// Each loaded insert's reported latency, frames, and the rate to
    /// read it in milliseconds (from the last snapshot).
    latency: HashMap<u32, u32>,
    /// Per-note expression each insert's plugin could not be sent.
    uncarried: HashMap<u32, u64>,
    rate: f64,
    /// Displayed meter levels (dB, falling), keyed cleanly by channel or main.
    meters: HashMap<MeterKey, Falling>,
    /// How far the Effects view's chain row is scrolled, points.
    pub(crate) chain_scroll: f32,
}

impl Default for Mixer {
    fn default() -> Self {
        Mixer {
            channel: Default::default(),
            show_io: false,
            show_inserts: true,
            show_sends: true,
            show_mix: true,
            detail: Detail::Mixer,
            focus: None,
            expand: None,
            picker: None,
            error: None,
            blocked: Vec::new(),
            param_filter: String::new(),
            latency: HashMap::new(),
            uncarried: HashMap::new(),
            rate: 48_000.0,
            meters: HashMap::new(),
            chain_scroll: 0.0,
        }
    }
}

/// What the strips need from outside the session.
pub struct Ctx<'a> {
    /// The device's ports.
    pub io: &'a crate::prefs::IoSetup,
    pub output: &'a str,
    /// The live input level (dB), shown on tracks being recorded.
    pub rec_db: f32,
    /// Engine meters (post-fader peaks since the last frame).
    pub meters: &'a Meters,
    pub flash: Option<&'a str>,
    pub keys: &'a Keymap,
}

/// Where each section of a strip sits.
#[derive(Clone, Copy)]
struct Sections {
    io: Option<Rect>,
    inserts: Option<Rect>,
    sends: Option<Rect>,
    mix: Option<Rect>,
}

impl Mixer {
    pub fn channel_window(&mut self, ctx: &egui::Context, s: &Snapshot, st: &Shared) {
        self.channel.show(ctx, s, st);
    }
    /// Whether any section is open (otherwise only the bar shows).
    /// The plugin picker is open (it draws over the device dock).
    pub fn picking(&self) -> bool {
        self.picker.is_some()
    }

    pub fn open(&self) -> bool {
        self.detail != Detail::Mixer
            || self.show_io
            || self.show_inserts
            || self.show_sends
            || self.show_mix
    }

    /// The Sends section's height for `returns` returns.
    fn sends_h(returns: usize) -> f32 {
        SEND_HEAD + returns.div_ceil(SENDS_PER_ROW).max(1) as f32 * SEND_ROW
    }

    /// The Inserts section's height for chains up to `longest` plugins.
    fn inserts_h(longest: usize) -> f32 {
        inserts::HEAD + (longest.max(2) + 1) as f32 * inserts::ROW + 4.0
    }

    /// The height that fits every open section, for a first layout.
    pub fn natural_height(&self, returns: usize, longest: usize) -> f32 {
        // The detail views (clip, devices) keep their own height: about half the window by default.
        if self.detail != Detail::Mixer {
            return BAR_H + crate::dock::DEFAULT_H + 60.0;
        }
        BAR_H + self.fixed_height(returns, longest) + if self.show_mix { MIX_DEFAULT } else { 0.0 }
    }

    /// The smallest useful height.
    pub fn min_height(&self, returns: usize, longest: usize) -> f32 {
        if self.detail != Detail::Mixer {
            return BAR_H + crate::dock::MIN_H;
        }
        // With the faders shown, Inserts and Sends give way to them
        // (`sections`), so only their least heights count.
        let (returns, longest) = if self.show_mix {
            (returns.min(SENDS_PER_ROW), 0)
        } else {
            (returns, longest)
        };
        BAR_H + self.fixed_height(returns, longest) + if self.show_mix { MIX_MIN } else { 0.0 }
    }

    fn fixed_height(&self, returns: usize, longest: usize) -> f32 {
        (if self.open() { STRIP_HEADER_H } else { 0.0 })
            + (if self.show_io { IO_H } else { 0.0 })
            + (if self.show_inserts {
                Self::inserts_h(longest)
            } else {
                0.0
            })
            + if self.show_sends {
                Self::sends_h(returns)
            } else {
                0.0
            }
    }

    fn sections(&self, rect: Rect, returns: usize, longest: usize) -> Sections {
        let band = |top: f32, h: f32| {
            Rect::from_min_max(
                pos2(rect.left(), top),
                pos2(rect.right(), (top + h).min(rect.bottom())),
            )
        };
        let top = (rect.top() + STRIP_HEADER_H).min(rect.bottom());
        let io = self.show_io.then(|| band(top, IO_H));
        let top = io.map_or(top, |r| r.bottom());
        // The faders keep at least their least height: a long chain or
        // many returns give way (Inserts first, then Sends, each down to
        // its own least; what no longer fits is clipped) rather than
        // pushing the faders out of the panel.
        let (mut inserts_h, mut sends_h) = (Self::inserts_h(longest), Self::sends_h(returns));
        if self.show_mix {
            let wanted = (if self.show_inserts { inserts_h } else { 0.0 })
                + (if self.show_sends { sends_h } else { 0.0 })
                + MIX_MIN;
            let mut short = (wanted - (rect.bottom() - top)).max(0.0);
            if self.show_inserts {
                let give = (inserts_h - Self::inserts_h(0)).clamp(0.0, short);
                inserts_h -= give;
                short -= give;
            }
            if self.show_sends {
                sends_h -= (sends_h - Self::sends_h(0)).clamp(0.0, short);
            }
        }
        let inserts = self.show_inserts.then(|| band(top, inserts_h));
        let top = inserts.map_or(top, |r| r.bottom());
        let sends = self.show_sends.then(|| band(top, sends_h));
        let top = sends.map_or(top, |r| r.bottom());
        let mix = self
            .show_mix
            .then(|| band(top, (rect.bottom() - top).max(0.0)));
        Sections {
            io,
            inserts,
            sends,
            mix,
        }
    }

    pub fn has_visible_meter_tail(&self, now: f64) -> bool {
        self.detail == Detail::Mixer && self.show_mix
            // The limiter's gain reduction shares the map but rests at 0 dB
            // (it repaints itself while reducing): only levels count here.
            && self.meters.iter().any(|(key, level)| *key != MeterKey::MainGr && level.at == now && level.value > widgets::METER_FLOOR_DB)
    }

    /// Decay in real time, including when a strip scrolls back into view.
    fn meter(&mut self, key: MeterKey, peak: f32, now: f64) -> f32 {
        let silent = Falling {
            value: -120.0,
            at: now,
        };
        let level = self.meters.entry(key).or_insert(silent);
        level.show(widgets::db(peak), now, 40.0)
    }

    /// Draw the mixer; returns what its controls (the Effects view's and
    /// the plugin picker's too) refused since it was last drawn.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        cx: &Ctx,
    ) -> Option<String> {
        let failed = self.error.take();
        self.blocked.clone_from(&s.blocked);
        self.latency.clone_from(&s.latency);
        self.uncarried.clone_from(&s.uncarried);
        self.rate = s.device.sample_rate;
        ui.style_mut().override_font_id = Some(sans(CONTROL));
        ui.style_mut().spacing.interact_size.y = 18.0;
        ui.style_mut().spacing.button_padding = Vec2::new(4.0, 1.0);
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), BAR_H));
        rule(ui.painter(), bar.left_bottom(), bar.right_bottom());
        let mut r = ui.child_ui(
            bar.shrink2(Vec2::new(8.0, 2.0)),
            Layout::right_to_left(Align::Center),
        );
        for (detail, name, tip) in [
            (
                Detail::Clip,
                "Clip",
                "The open clip: a MIDI clip’s notes, an audio clip’s pitch",
            ),
            (Detail::Devices, "Devices", "Open the plugins’ own editors"),
            (
                Detail::Effects,
                "Effects",
                "Edit the selected track’s signal chain and scenes",
            ),
        ] {
            if toggle(&mut r, name, self.detail == detail)
                .on_hover_text(tip)
                .clicked()
            {
                self.detail = if self.detail == detail {
                    Detail::Mixer
                } else {
                    detail
                };
            }
        }
        if r.button("Strip")
            .on_hover_text("EQ, compression, tuner and pan for the selected channel")
            .clicked()
        {
            if let Some(t) = s
                .tracks
                .iter()
                .find(|t| Some(t.id) == s.selected && t.split_instrument().is_none())
            {
                crate::studio::show_strip(
                    st,
                    Some(crate::channel_strip::ChannelTarget::Track(t.id)),
                );
            } else {
                crate::studio::show_strip(st, Some(crate::channel_strip::ChannelTarget::Main));
            }
        }
        r.add_space(6.0);
        let devices = self.detail != Detail::Mixer;
        let mut back = false;
        let faders = cx.keys.tip("Faders", Command::ToggleMixer);
        for (label, tip, flag) in [
            ("Mixer", faders.as_str(), &mut self.show_mix),
            ("Sends", "Send levels", &mut self.show_sends),
            ("Inserts", "Plugin chains", &mut self.show_inserts),
            ("I/O", "In/out routing", &mut self.show_io),
        ] {
            if toggle(&mut r, label, *flag && !devices)
                .on_hover_text(tip)
                .clicked()
            {
                if devices {
                    *flag = true;
                    back = true;
                } else {
                    *flag = !*flag;
                }
            }
        }
        // A failure in red; else what is in progress (the device opening), dim.
        let said = match failed.as_deref().or(cx.flash) {
            Some(e) => Some((e, RED)),
            None => s.status.as_deref().map(|n| (n, DIM)),
        };
        if let Some((e, ink)) = said {
            let free = r.available_rect_before_wrap();
            if free.width() > 24.0 {
                let mut b = ui.child_ui(free, Layout::left_to_right(Align::Center));
                b.add(egui::Label::new(RichText::new(e).color(ink)).truncate(true))
                    .on_hover_text(e);
            }
        }
        if back {
            self.detail = Detail::Mixer;
        }
        if devices || !self.open() {
            return failed;
        }

        let returns: Vec<&crate::session::Track> =
            s.tracks.iter().filter(|t| t.is_return()).collect();
        let body = Rect::from_min_max(pos2(full.left(), bar.bottom()), full.max);
        let main_rect = Rect::from_min_max(pos2(body.right() - STRIP_W, body.top()), body.max);
        let tracks_rect = Rect::from_min_max(body.min, pos2(main_rect.left() - 6.0, body.bottom()));
        let longest = s.tracks.iter().map(|t| t.inserts.len()).max().unwrap_or(0);
        let layout = self.sections(
            Rect::from_min_size(body.min, Vec2::new(STRIP_W, body.height())),
            returns.len(),
            longest,
        );
        let nodes = crate::session::groups::nodes(&s.tracks);
        let shown = nodes.iter().filter(|n| !n.hidden).count();
        let mut area = ui.child_ui(tracks_rect, Layout::left_to_right(Align::Min));
        egui::ScrollArea::horizontal()
            .id_source("mixer-strips")
            .auto_shrink([false, false])
            .show(&mut area, |ui| {
                // A mouse wheel turns the strips (trackpads already scroll them sideways).
                crate::widgets::wheel_turns_sideways(ui);
                let (row, _) = ui.allocate_exact_size(
                    Vec2::new((STRIP_W + 1.0) * shown as f32 + 6.0, body.height()),
                    Sense::hover(),
                );
                let mut x = row.left();
                let mut number = 0;
                for (i, t) in s.tracks.iter().enumerate() {
                    if nodes[i].hidden {
                        continue;
                    }
                    if t.is_return() && !returns.is_empty() && t.id == returns[0].id {
                        // A gap and a rule between the tracks and the returns.
                        rule(
                            ui.painter(),
                            pos2(x + 2.0, row.top()),
                            pos2(x + 2.0, row.bottom()),
                        );
                        x += 6.0;
                    }
                    if !t.is_return() {
                        number += 1;
                    }
                    let rect =
                        Rect::from_min_size(pos2(x, row.top()), Vec2::new(STRIP_W, row.height()));
                    let at =
                        |r: Option<Rect>| r.map(|r| r.translate(Vec2::new(x - body.left(), 0.0)));
                    let sections = Sections {
                        io: at(layout.io),
                        inserts: at(layout.inserts),
                        sends: at(layout.sends),
                        mix: at(layout.mix),
                    };
                    if ui.is_rect_visible(rect) || ui.input(|i| i.pointer.any_down()) {
                        ui.push_id(t.id, |ui| {
                            self.strip(
                                ui, rect, sections, number, t, &nodes[i], &returns, s, st, cx,
                            )
                        });
                    }
                    x += STRIP_W + 1.0;
                }
            });
        rule(
            ui.painter(),
            pos2(main_rect.left() - 3.0, body.top()),
            pos2(main_rect.left() - 3.0, body.bottom()),
        );
        let at = |r: Option<Rect>| {
            r.map(|r| r.translate(Vec2::new(main_rect.left() - body.left(), 0.0)))
        };
        let sections = Sections {
            io: at(layout.io),
            inserts: at(layout.inserts),
            sends: at(layout.sends),
            mix: at(layout.mix),
        };
        self.main_strip(ui, main_rect, sections, s, st, cx);
        failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_control_refused_is_drawn_in_the_bar_and_returned_once() {
        let st = crate::studio::test_shared(Vec::new());
        let (s, keys) = (crate::studio::snapshot(&st), Keymap::defaults());
        let mut mixer = Mixer {
            error: Some("no such plugin".into()),
            ..Mixer::default()
        };
        let mut frame = || {
            let (mut said, mut drew) = (None, false);
            let out = egui::Context::default().run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let cx = Ctx {
                        io: &s.io,
                        output: &s.device.output,
                        rec_db: -60.0,
                        meters: &crate::studio::meters(&st),
                        flash: None,
                        keys: &keys,
                    };
                    said = mixer.show(ui, &s, &st, &cx);
                });
            });
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    drew |= t.galley.text() == "no such plugin";
                }
            }
            (said, drew)
        };
        assert_eq!(frame(), (Some("no such plugin".to_string()), true));
        assert_eq!(frame(), (None, false));
    }
}
