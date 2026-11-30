//! The mixer, docked under the arrangement as in Ableton: a slim bar
//! (messages on the left; I/O, Sends and Mixer section toggles on the
//! right) over one strip per track, then the return tracks, then Main.
//! The panel's top edge drags to resize it; the mix section (faders)
//! takes whatever height the I/O and Sends sections leave.

mod controls;
mod inserts;
mod main_strip;
mod strip;

use std::collections::HashMap;

use eframe::egui::{self, pos2, Align, FontId, Layout, Rect, RichText, Sense, Stroke, Vec2};

use crate::studio::{Meters, Shared, Snapshot};
use crate::theme::*;
use controls::toggle;

pub const BAR_H: f32 = 22.0;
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

pub struct Mixer {
    pub show_io: bool,
    pub show_inserts: bool,
    pub show_sends: bool,
    pub show_mix: bool,
    /// Show the device dock (the focused track's plugins) over the mixer.
    pub show_devices: bool,
    /// Show the piano roll (the open MIDI clip) over the mixer.
    pub show_clip: bool,
    /// The insert the device dock shows.
    pub focus: Option<u32>,
    /// An insert asked for at full size (taken by the dock).
    pub expand: Option<u32>,
    picker: Option<inserts::Picker>,
    /// A failed action to report (the window shows it).
    pub error: Option<String>,
    /// Plugins safe mode keeps off (from the last snapshot).
    blocked: Vec<String>,
    /// Displayed meter levels (dB, falling), by track; Main under `u32::MAX`.
    meters: HashMap<u32, f32>,
}

impl Default for Mixer {
    fn default() -> Self {
        Mixer {
            show_io: false,
            show_inserts: true,
            show_sends: true,
            show_mix: true,
            show_devices: false,
            show_clip: false,
            focus: None,
            expand: None,
            picker: None,
            error: None,
            blocked: Vec::new(),
            meters: HashMap::new(),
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
    /// Whether any section is open (otherwise only the bar shows).
    /// The plugin picker is open (it draws over the device dock).
    pub fn picking(&self) -> bool {
        self.picker.is_some()
    }

    pub fn open(&self) -> bool {
        self.show_clip || self.show_devices || self.show_io || self.show_inserts || self.show_sends || self.show_mix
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
        if self.show_devices || self.show_clip {
            return BAR_H + crate::dock::DEFAULT_H + 60.0;
        }
        BAR_H + self.fixed_height(returns, longest) + if self.show_mix { MIX_DEFAULT } else { 0.0 }
    }

    /// The smallest useful height.
    pub fn min_height(&self, returns: usize, longest: usize) -> f32 {
        if self.show_devices || self.show_clip {
            return BAR_H + crate::dock::MIN_H;
        }
        BAR_H + self.fixed_height(returns, longest) + if self.show_mix { MIX_MIN } else { 0.0 }
    }

    fn fixed_height(&self, returns: usize, longest: usize) -> f32 {
        (if self.show_io { IO_H } else { 0.0 })
            + (if self.show_inserts { Self::inserts_h(longest) } else { 0.0 })
            + if self.show_sends { Self::sends_h(returns) } else { 0.0 }
    }

    fn sections(&self, rect: Rect, returns: usize, longest: usize) -> Sections {
        let band = |top: f32, h: f32| Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), (top + h).min(rect.bottom())));
        let io = self.show_io.then(|| band(rect.top(), IO_H));
        let top = io.map_or(rect.top(), |r| r.bottom());
        let inserts = self.show_inserts.then(|| band(top, Self::inserts_h(longest)));
        let top = inserts.map_or(top, |r| r.bottom());
        let sends = self.show_sends.then(|| band(top, Self::sends_h(returns)));
        let top = sends.map_or(top, |r| r.bottom());
        let mix = self.show_mix.then(|| band(top, (rect.bottom() - top).max(0.0)));
        Sections { io, inserts, sends, mix }
    }

    /// Peak-hold meter: the new level, or the last one falling 1.2 dB a frame.
    fn meter(&mut self, key: u32, peak: f32) -> f32 {
        let db = if peak > 0.0 { 20.0 * peak.log10() } else { -120.0 };
        let m = self.meters.entry(key).or_insert(-120.0);
        *m = db.max(*m - 1.2);
        *m
    }

    pub fn show(&mut self, ui: &mut egui::Ui, s: &Snapshot, st: &Shared, cx: &Ctx) {
        self.blocked.clone_from(&s.blocked);
        ui.style_mut().override_font_id = Some(FontId::proportional(11.5));
        ui.style_mut().spacing.interact_size.y = 18.0;
        ui.style_mut().spacing.button_padding = Vec2::new(4.0, 1.0);
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), BAR_H));
        ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, LINE));
        let mut b = ui.child_ui(bar.shrink2(Vec2::new(8.0, 2.0)), Layout::left_to_right(Align::Center));
        if let Some(e) = cx.flash {
            b.label(RichText::new(e).color(RED));
        }
        let mut r = ui.child_ui(bar.shrink2(Vec2::new(8.0, 2.0)), Layout::right_to_left(Align::Center));
        // Devices and Clip swap the body for the device dock or the piano
        // roll; a mixer section brings the strips back.
        if toggle(&mut r, "Clip", self.show_clip).on_hover_text("The open MIDI clip's notes (double-click a MIDI clip)").clicked() {
            self.show_clip = !self.show_clip;
            self.show_devices = false;
        }
        if toggle(&mut r, "Devices", self.show_devices).on_hover_text("The track's plugins, docked (their own faces)").clicked() {
            self.show_devices = !self.show_devices;
            self.show_clip = false;
        }
        r.add_space(6.0);
        let devices = self.show_devices || self.show_clip;
        let mut back = false;
        for (label, tip, flag) in [
            ("Mixer", "Faders (⌘⌥M)", &mut self.show_mix),
            ("Sends", "Send levels", &mut self.show_sends),
            ("Inserts", "Plugin chains", &mut self.show_inserts),
            ("I/O", "In/out routing", &mut self.show_io),
        ] {
            if toggle(&mut r, label, *flag && !devices).on_hover_text(tip).clicked() {
                if devices {
                    *flag = true;
                    back = true;
                } else {
                    *flag = !*flag;
                }
            }
        }
        if back {
            self.show_devices = false;
            self.show_clip = false;
        }
        if devices || !self.open() {
            return;
        }

        let returns: Vec<&crate::session::Track> = s.tracks.iter().filter(|t| t.is_return()).collect();
        let body = Rect::from_min_max(pos2(full.left(), bar.bottom()), full.max);
        let main_rect = Rect::from_min_max(pos2(body.right() - STRIP_W, body.top()), body.max);
        let tracks_rect = Rect::from_min_max(body.min, pos2(main_rect.left() - 6.0, body.bottom()));
        let longest = s.tracks.iter().map(|t| t.inserts.len()).max().unwrap_or(0);
        let layout = self.sections(Rect::from_min_size(body.min, Vec2::new(STRIP_W, body.height())), returns.len(), longest);
        let mut area = ui.child_ui(tracks_rect, Layout::left_to_right(Align::Min));
        egui::ScrollArea::horizontal().id_source("mixer-strips").auto_shrink([false, false]).show(&mut area, |ui| {
            let (row, _) = ui.allocate_exact_size(Vec2::new((STRIP_W + 1.0) * s.tracks.len() as f32 + 6.0, body.height()), Sense::hover());
            let mut x = row.left();
            let mut number = 0;
            for t in &s.tracks {
                if t.is_return() && !returns.is_empty() && t.id == returns[0].id {
                    // A gap and a rule between the tracks and the returns.
                    ui.painter().line_segment([pos2(x + 2.0, row.top()), pos2(x + 2.0, row.bottom())], Stroke::new(1.0, LINE));
                    x += 6.0;
                }
                if !t.is_return() {
                    number += 1;
                }
                let rect = Rect::from_min_size(pos2(x, row.top()), Vec2::new(STRIP_W, row.height()));
                let at = |r: Option<Rect>| r.map(|r| r.translate(Vec2::new(x - body.left(), 0.0)));
                let sections = Sections { io: at(layout.io), inserts: at(layout.inserts), sends: at(layout.sends), mix: at(layout.mix) };
                ui.push_id(t.id, |ui| self.strip(ui, rect, sections, number, t, &returns, s, st, cx));
                x += STRIP_W + 1.0;
            }
        });
        ui.painter().line_segment([pos2(main_rect.left() - 3.0, body.top()), pos2(main_rect.left() - 3.0, body.bottom())], Stroke::new(1.0, LINE));
        let at = |r: Option<Rect>| r.map(|r| r.translate(Vec2::new(main_rect.left() - body.left(), 0.0)));
        let sections = Sections { io: at(layout.io), inserts: at(layout.inserts), sends: at(layout.sends), mix: at(layout.mix) };
        self.main_strip(ui, main_rect, sections, s, st, cx);
        self.picker(ui.ctx(), st);
    }
}
