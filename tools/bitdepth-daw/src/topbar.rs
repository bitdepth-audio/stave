//! The top bar, laid out like Ableton's control bar:
//! musical time on the left (tap, tempo, meter, metronome, grid), the
//! transport in the centre (position, play, stop, record), editing tools
//! on the right (draw, follow, loop) and the machine at the far right
//! (CPU, sample rate, menu).

use std::time::Duration;

use crate::Instant;

use eframe::egui::{
    self, pos2, Align, Layout, Painter, Rect, RichText, Sense, Shape, Stroke, Vec2,
};

use crate::keys::{Command, Keymap};
use crate::menubar::Action::{self, Run};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets;

pub const HEIGHT: f32 = 30.0;
const H: f32 = 20.0;
const GRIDS: &[(u32, &str)] = &[
    (0, "Adaptive"),
    (1, "1 Bar"),
    (2, "1/2"),
    (4, "1/4"),
    (8, "1/8"),
    (16, "1/16"),
    (32, "1/32"),
];
const METERS: &[(u32, u32)] = &[(2, 4), (3, 4), (4, 4), (5, 4), (6, 8), (7, 8), (12, 8)];

pub struct TopBar {
    taps: Vec<Instant>,
    pub draw: bool,
    pub follow: bool,
    cpu: Cpu,
    /// The right group's width last frame (it is laid out after the
    /// centre, which must keep clear of it).
    right_w: f32,
}

impl Default for TopBar {
    fn default() -> Self {
        TopBar {
            taps: Vec::new(),
            draw: false,
            follow: true,
            cpu: Cpu::new(),
            right_w: 0.0,
        }
    }
}

impl TopBar {
    /// Draw the bar; returns what its buttons and menu asked for, and an
    /// error to show.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        keys: &Keymap,
    ) -> (Vec<Action>, Option<String>) {
        let mut fired = Vec::new();
        let mut err = None;
        {
            let style = ui.style_mut();
            style.override_font_id = Some(mono(CONTROL));
            style.spacing.button_padding = Vec2::new(7.0, 2.0);
            style.spacing.interact_size.y = H;
            style.spacing.item_spacing = Vec2::new(4.0, 0.0);
        }
        let full = ui.max_rect();

        // Left: musical time.
        let mut left = ui.child_ui(full, Layout::left_to_right(Align::Center));
        let t = &s.transport;
        if left
            .add(
                egui::Button::new("Tap")
                    .fill(RAISE)
                    .min_size(Vec2::new(0.0, H)),
            )
            .on_hover_text("Tap tempo")
            .clicked()
        {
            if let Some(bpm) = self.tap() {
                err = studio::set_transport(st, |t| t.tempo = bpm).err();
            }
        }
        let mut bpm = t.tempo;
        let drag = egui::DragValue::new(&mut bpm)
            .speed(0.2)
            .clamp_range(20.0..=999.0)
            .fixed_decimals(2);
        if left
            .add_sized([58.0, H], drag)
            .on_hover_text("Tempo (drag or double-click to type)")
            .changed()
        {
            err = studio::set_transport(st, |t| t.tempo = (bpm * 100.0).round() / 100.0).err();
        }
        let mut meter = None;
        egui::ComboBox::from_id_source("meter")
            .selected_text(format!("{} / {}", t.num, t.den))
            .width(54.0)
            .show_ui(&mut left, |ui| {
                for &(n, d) in METERS {
                    if ui
                        .selectable_label(t.num == n && t.den == d, format!("{n} / {d}"))
                        .clicked()
                    {
                        meter = Some((n, d));
                    }
                }
            });
        if let Some((n, d)) = meter {
            err = studio::set_transport(st, |t| (t.num, t.den) = (n, d)).err();
        }
        if icon(&mut left, t.metronome, AMBER, "Metronome", paint_metronome) {
            fired.push(Run(Command::ToggleMetronome));
        }
        left.add_space(6.0);
        let mut grid = None;
        let label = GRIDS.iter().find(|g| g.0 == t.grid).map_or("?", |g| g.1);
        egui::ComboBox::from_id_source("grid")
            .selected_text(label)
            .width(56.0)
            .show_ui(&mut left, |ui| {
                ui.label(RichText::new("Grid").small().color(DIM));
                for &(g, name) in GRIDS {
                    if ui.selectable_label(t.grid == g, name).clicked() {
                        grid = Some(g);
                    }
                }
            });
        if let Some(g) = grid {
            err = studio::set_transport(st, |t| t.grid = g).err();
        }

        // Centre: position and transport.
        // Centred in the window, but pushed clear of the left group and of
        // the right group (its width last frame) when the window is narrow.
        const CENTRE_W: f32 = 256.0;
        const CLEAR: f32 = 8.0;
        let lo = left.min_rect().right() + CLEAR + CENTRE_W / 2.0;
        let hi = full.right() - self.right_w - CLEAR - CENTRE_W / 2.0;
        let cx = full.center().x.min(hi).max(lo);
        let centre_rect = Rect::from_center_size(
            pos2(cx, full.center().y),
            Vec2::new(CENTRE_W, full.height()),
        );
        let mut centre = ui.child_ui(centre_rect, Layout::left_to_right(Align::Center));
        let (bar, beat, six) = t.position(s.position);
        let (pos, _) = centre.allocate_exact_size(Vec2::new(90.0, H), Sense::hover());
        centre.painter().rect_filled(pos, 3.0, GROUND);
        centre.painter().text(
            pos.center(),
            egui::Align2::CENTER_CENTER,
            format!("{bar:>3}. {beat}. {six}"),
            mono(NAME),
            FG,
        );
        centre.add_space(4.0);
        if icon(
            &mut centre,
            s.activity.is_playing(),
            TEAL,
            &keys.tip("Play / stop", Command::PlayStop),
            paint_play,
        ) {
            fired.push(Run(Command::PlayStop));
        }
        if icon(&mut centre, false, FG, "Stop", paint_stop) {
            studio::stop(st);
        }
        if icon(
            &mut centre,
            s.activity.is_recording(),
            RED,
            &keys.tip("Record onto armed tracks", Command::Record),
            paint_record,
        ) {
            fired.push(Run(Command::Record));
        }
        centre.add_space(4.0);
        if icon(
            &mut centre,
            s.auto_arm,
            RED,
            "Automation arm: moving a control while playing writes automation (Touch)",
            paint_auto_arm,
        ) {
            fired.push(Run(Command::AutomationArm));
        }
        if icon(
            &mut centre,
            s.overridden,
            AMBER,
            "Re-enable automation overridden by manual changes",
            paint_reenable,
        ) {
            fired.push(Run(Command::ReenableAutomation));
        }

        // Right: machine at the far edge, then the editing tools.
        let mut right = ui.child_ui(full, Layout::right_to_left(Align::Center));
        // The menu: projects, the browser, settings (see projects/menu.rs).
        let menu = egui::Id::new("menu");
        let menu_open = right.memory(|m| m.is_popup_open(menu));
        if icon(
            &mut right,
            menu_open,
            FG,
            "Menu: projects, browser, audio settings",
            paint_menu,
        ) {
            right.memory_mut(|m| m.toggle_popup(menu));
        }
        let anchor = right.interact(right.min_rect(), menu.with("anchor"), Sense::hover());
        fired.extend(crate::projects::menu::show(&right, menu, &anchor, s, keys));
        right.add_space(6.0);
        let khz = s.device.sample_rate / 1000.0;
        right.label(
            RichText::new(if khz.fract() == 0.0 {
                format!("{khz:.0} kHz")
            } else {
                format!("{khz:.1} kHz")
            })
            .color(DIM),
        );
        right.add_space(8.0);
        let proc_pct = self.cpu.read();
        let pct = crate::studio::perf::dsp_pct(st);
        right
            .label(RichText::new(format!("{pct:>3.0} %")).color(if pct > 80.0 { RED } else { FG }))
            .on_hover_text(format!("DSP load: {pct:.1}% of audio block period\nProcess CPU: {proc_pct:.1}% (sum across cores)"));
        let (bar_r, _) = right.allocate_exact_size(Vec2::new(4.0, 14.0), Sense::hover());
        let load = if pct > 80.0 { RED } else { AMBER };
        widgets::bar(right.painter(), bar_r, pct / 100.0, load);
        right.label(RichText::new("DSP").color(DIM));
        right.add_space(18.0);
        if icon(&mut right, t.looping, AMBER, "Loop", paint_loop) {
            fired.push(Run(Command::ToggleLoop));
        }
        if icon(
            &mut right,
            self.follow,
            AMBER,
            "Follow the playhead",
            paint_follow,
        ) {
            self.follow = !self.follow;
        }
        if icon(
            &mut right,
            self.draw,
            AMBER,
            &(keys.tip("Draw mode", Command::DrawMode) + ": paint automation steps on the grid"),
            paint_pencil,
        ) {
            fired.push(Run(Command::DrawMode));
        }
        self.right_w = right.min_rect().width();
        (fired, err)
    }

    /// Tap tempo: the mean of the recent taps' intervals (taps more than
    /// two seconds apart start over).
    fn tap(&mut self) -> Option<f64> {
        let now = Instant::now();
        if self
            .taps
            .last()
            .is_some_and(|l| now - *l > Duration::from_secs(2))
        {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > 5 {
            self.taps.remove(0);
        }
        if self.taps.len() < 2 {
            return None;
        }
        let span = (*self.taps.last().unwrap() - self.taps[0]).as_secs_f64();
        Some((60.0 / (span / (self.taps.len() - 1) as f64)).clamp(20.0, 999.0))
    }
}

/// A small square tool button with a painted icon; `on` fills it.
fn icon(
    ui: &mut egui::Ui,
    on: bool,
    on_col: egui::Color32,
    tip: &str,
    paint: fn(&Painter, Rect, egui::Color32, bool),
) -> bool {
    let (r, _) = ui.allocate_exact_size(Vec2::new(26.0, H), Sense::hover());
    let (hit, ink) = widgets::button(ui, r, tip, on, on_col, tip, widgets::Look::TOOL);
    paint(ui.painter(), r.shrink2(Vec2::new(8.0, 5.0)), ink, on);
    hit
}

fn paint_play(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let r = Rect::from_center_size(r.center(), Vec2::splat(r.height()));
    p.add(Shape::convex_polygon(
        vec![r.left_top(), pos2(r.right(), r.center().y), r.left_bottom()],
        ink,
        Stroke::NONE,
    ));
}
fn paint_stop(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    p.rect_filled(
        Rect::from_center_size(r.center(), Vec2::splat(r.height() - 1.0)),
        1.0,
        ink,
    );
}
fn paint_record(p: &Painter, r: Rect, ink: egui::Color32, on: bool) {
    p.circle_filled(r.center(), r.height() / 2.0, if on { ink } else { RED });
}
/// An envelope with a record dot: automation arm.
fn paint_auto_arm(p: &Painter, r: Rect, ink: egui::Color32, on: bool) {
    let s = Stroke::new(1.4_f32, ink);
    let pts = vec![
        pos2(r.left(), r.bottom() - 1.0),
        pos2(r.left() + r.width() * 0.35, r.top() + 2.0),
        pos2(r.left() + r.width() * 0.6, r.bottom() - 3.0),
        pos2(r.right(), r.top() + 1.0),
    ];
    p.add(Shape::line(pts, s));
    p.circle_filled(
        pos2(r.right() - 1.0, r.bottom() - 1.5),
        2.5,
        if on { ink } else { RED },
    );
}
/// A curved return arrow: re-enable automation.
fn paint_reenable(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let c = r.center();
    let rad = r.height() / 2.0;
    let arc: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let a = std::f32::consts::PI * (0.15 + 1.5 * i as f32 / 16.0);
            pos2(c.x + rad * a.cos(), c.y - rad * a.sin())
        })
        .collect();
    let end = arc[arc.len() - 1];
    p.add(Shape::line(arc, Stroke::new(1.4_f32, ink)));
    p.add(Shape::convex_polygon(
        vec![
            end + Vec2::new(-3.0, -2.0),
            end + Vec2::new(3.0, -2.0),
            end + Vec2::new(0.0, 3.0),
        ],
        ink,
        Stroke::NONE,
    ));
}
fn paint_metronome(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let r = Rect::from_center_size(r.center(), Vec2::new(r.height() * 0.9, r.height()));
    let s = Stroke::new(1.3_f32, ink);
    p.add(Shape::closed_line(
        vec![
            pos2(r.center().x - 1.5, r.top()),
            pos2(r.center().x + 1.5, r.top()),
            r.right_bottom(),
            r.left_bottom(),
        ],
        s,
    ));
    p.line_segment(
        [
            pos2(r.center().x, r.bottom() - 2.0),
            pos2(r.right() + 1.0, r.top() + 2.0),
        ],
        s,
    );
}
fn paint_pencil(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let r = Rect::from_center_size(r.center(), Vec2::splat(r.height()));
    p.line_segment(
        [r.left_bottom() + Vec2::new(2.0, -2.0), r.right_top()],
        Stroke::new(3.0_f32, ink),
    );
    p.add(Shape::convex_polygon(
        vec![
            r.left_bottom(),
            r.left_bottom() + Vec2::new(0.0, -3.5),
            r.left_bottom() + Vec2::new(3.5, 0.0),
        ],
        ink,
        Stroke::NONE,
    ));
}
fn paint_follow(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let s = Stroke::new(1.4_f32, ink);
    let (y, x0, x1) = (r.center().y, r.left(), r.right() - 3.0);
    p.line_segment([pos2(x0, y), pos2(x1, y)], s);
    p.line_segment([pos2(x1 - 4.0, y - 4.0), pos2(x1, y)], s);
    p.line_segment([pos2(x1 - 4.0, y + 4.0), pos2(x1, y)], s);
    p.line_segment([pos2(r.right(), r.top()), pos2(r.right(), r.bottom())], s);
}
fn paint_loop(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    let s = Stroke::new(1.4_f32, ink);
    let b = r.shrink2(Vec2::new(0.0, 1.5));
    p.rect_stroke(b, 3.0, s);
    let (x, y) = (b.center().x + 1.0, b.top());
    p.add(Shape::convex_polygon(
        vec![
            pos2(x - 2.5, y - 3.0),
            pos2(x + 2.5, y),
            pos2(x - 2.5, y + 3.0),
        ],
        ink,
        Stroke::NONE,
    ));
}
fn paint_menu(p: &Painter, r: Rect, ink: egui::Color32, _: bool) {
    for i in 0..3 {
        let y = r.top() + 1.0 + i as f32 * (r.height() - 2.0) / 2.0;
        p.line_segment(
            [pos2(r.left(), y), pos2(r.right(), y)],
            Stroke::new(1.5_f32, ink),
        );
    }
}

/// This process's CPU use, as % of one core, sampled twice a second.
struct Cpu {
    at: Instant,
    used: f64,
    pct: f32,
}

impl Cpu {
    fn new() -> Self {
        Cpu {
            at: Instant::now(),
            used: cpu_seconds(),
            pct: 0.0,
        }
    }
    fn read(&mut self) -> f32 {
        let dt = self.at.elapsed().as_secs_f64();
        if dt >= 0.5 {
            let used = cpu_seconds();
            self.pct = ((used - self.used) / dt * 100.0) as f32;
            (self.at, self.used) = (Instant::now(), used);
        }
        self.pct
    }
}

#[cfg(unix)]
fn cpu_seconds() -> f64 {
    // SAFETY: getrusage fills the struct it is given; zeroed is a valid rusage.
    let u = unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut u);
        u
    };
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    tv(u.ru_utime) + tv(u.ru_stime)
}

#[cfg(windows)]
fn cpu_seconds() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut exited, mut kernel, mut user] = [zero; 4];
    // SAFETY: the current-process pseudo handle needs no closing; each
    // pointer is to a FILETIME we own.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        );
    }
    // FILETIMEs count 100 ns ticks.
    let ticks =
        |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64;
    (ticks(kernel) + ticks(user)) / 1e7
}

#[cfg(target_arch = "wasm32")]
fn cpu_seconds() -> f64 {
    0.0
}
