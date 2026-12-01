//! Native implementation of the approved light Drum Bus interface.
//! UI prototype only: interactive Stave parameters with deterministic simulated displays.
//! cargo run --offline -p stave-storybook --example drum_bus_light -- --screenshot
//! cargo run --offline -p stave-storybook --example drum_bus_light
#![allow(clippy::too_many_arguments)] // drawing helpers take a widget's full geometry and state
use stave_core::params::{
    AnyParam, BoolParam, EnumParam, FloatParam, ParamId, Params, Range, Unit,
};
use stave_core::{param_enum, Controller, Normalized};
use stave_face::{
    leaf, Area, Bind, BindParam, Face, Frame, Gesture, Grab, Part, Reads, Runtime, Theme,
};
use stave_ui::{
    layout::Rect,
    scene::{pt, Brush, Family, Font, Path, Scene, Stroke, TextAlign},
    style::Color,
};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};
#[path = "drum_bus_light/draw.rs"]
mod draw;
use draw::*;
const PAPER: u32 = 0xededeb;
const INK: u32 = 0x292c32;
const MUTED: u32 = 0x656972;
const RULE: u32 = 0xbfc1c4;
const BLUE: u32 = 0x365fe8;
const RES: usize = 0;
const HARSH: usize = 1;
const FOCUS: usize = 2;
const DRIVE: usize = 3;
const CRUSH: usize = 4;
const BLEND: usize = 5;
const TRIM: usize = 6;
const MIX: usize = 7;
const BYPASS: usize = 8;
const CLEAN: usize = 9;
const CHARACTER: usize = 10;
const SHAPE: usize = 11;
const LOW: usize = 12;
const HIGH: usize = 13;
const EQ: usize = 14;
const BAND: usize = 20;
const STRIDE: usize = 7;
const VOICE: usize = 48;
const SCOPE: usize = 49;
const DELTA: usize = 50;
const AB: usize = 51;
const PRESET: usize = 52;
const UNDO: usize = 53;
param_enum! {const VOICES:Voice=["Warm","Bite","Break"];}
param_enum! {const SCOPES:Scope=["Full","Low","Mid","High"];}
param_enum! {const PRESETS:PresetName=["Focused / 01","Open / 02","Heavy / 03"];}
struct Model {
    p: Vec<Box<dyn AnyParam>>,
}
impl Model {
    fn new() -> Self {
        let mut m = Self { p: vec![] };
        for (n, v) in [("Resonance", 0.35), ("Harshness", 0.24)] {
            m.float(n, Range::linear(0., 1.), v, Unit::Percent);
        }
        m.float("Focus", Range::log(1500., 12000.), 4200., Unit::Hz);
        m.float("Drive", Range::linear(0., 24.), 7., Unit::Db);
        m.float("Crush", Range::linear(0., 1.), 0.14, Unit::Percent);
        m.float("Blend", Range::linear(0., 1.), 0.4, Unit::Percent);
        m.float("Output", Range::linear(-12., 12.), -0.8, Unit::Db);
        m.float("Mix", Range::linear(0., 1.), 1., Unit::Percent);
        for (n, v) in [
            ("Bypass", false),
            ("Clean", true),
            ("Character", true),
            ("Shape", true),
        ] {
            m.boolean(n, v);
        }
        m.float("Low crossover", Range::log(60., 800.), 140., Unit::Hz);
        m.float("High crossover", Range::log(1000., 10000.), 4000., Unit::Hz);
        for (f, g) in [(80., 2.), (320., -2.4), (8000., 1.5)] {
            m.float("EQ frequency", Range::log(20., 20000.), f, Unit::Hz);
            m.float("EQ gain", Range::linear(-12., 12.), g, Unit::Db);
        }
        for _ in 0..4 {
            m.float("Punch", Range::linear(-1., 1.), 0.28, Unit::Percent);
            m.float("Body", Range::linear(-1., 1.), 0.12, Unit::Percent);
            m.float("Tail", Range::linear(-1., 1.), -0.18, Unit::Percent);
            m.float("Threshold", Range::linear(-48., 0.), -18., Unit::Db);
            m.float("Ratio", Range::linear(1., 10.), 2.5, Unit::Ratio);
            m.float("Attack", Range::log(0.5, 100.), 24., Unit::Ms);
            m.float("Release", Range::log(10., 600.), 120., Unit::Ms);
        }
        m.p.push(Box::new(EnumParam::new(
            ParamId(VOICE as u32 + 1),
            "Voice",
            Voice(0),
        )));
        m.p.push(Box::new(EnumParam::new(
            ParamId(SCOPE as u32 + 1),
            "Band",
            Scope(2),
        )));
        m.boolean("Delta preview", false);
        m.boolean("A/B", false);
        m.p.push(Box::new(EnumParam::new(
            ParamId(PRESET as u32 + 1),
            "Preset",
            PresetName(0),
        )));
        m.boolean("Undo", false);
        m
    }
    fn float(&mut self, n: &'static str, r: Range, v: f64, u: Unit) {
        self.p.push(Box::new(
            FloatParam::new(ParamId(self.p.len() as u32 + 1), n, r)
                .default(v)
                .unit(u),
        ));
    }
    fn boolean(&mut self, n: &'static str, v: bool) {
        self.p.push(Box::new(BoolParam::new(
            ParamId(self.p.len() as u32 + 1),
            n,
            v,
        )));
    }
    fn snapshot(&self) -> Vec<f64> {
        self.p.iter().map(|p| p.normalized()).collect()
    }
    fn restore(&self, v: &[f64]) {
        for (p, v) in self.p.iter().zip(v) {
            p.set_normalized(*v);
        }
    }
}
impl Params for Model {
    fn count(&self) -> usize {
        self.p.len()
    }
    fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
        self.p.get(i).map(|p| p.as_ref())
    }
}
struct Control {
    m: Arc<Model>,
    history: RefCell<Vec<Vec<f64>>>,
    start: RefCell<Option<Vec<f64>>>,
    depth: Cell<usize>,
    banks: RefCell<[Vec<f64>; 2]>,
}
impl Control {
    fn new(m: Arc<Model>) -> Self {
        let values = m.snapshot();
        Self {
            m,
            history: RefCell::new(vec![]),
            start: RefCell::new(None),
            depth: Cell::new(0),
            banks: RefCell::new([values.clone(), values]),
        }
    }
    fn norm(&self, i: usize) -> f64 {
        self.m.p[i].normalized()
    }
}
impl Controller for Control {
    fn param(&self, id: ParamId) -> Option<&dyn AnyParam> {
        id.0.checked_sub(1)
            .and_then(|i| self.m.by_index(i as usize))
    }
    fn begin(&self, id: ParamId) {
        if id.0 == UNDO as u32 + 1 {
            return;
        }
        if self.depth.get() == 0 {
            *self.start.borrow_mut() = Some(self.m.snapshot());
        }
        self.depth.set(self.depth.get() + 1);
    }
    fn set(&self, id: ParamId, v: Normalized) {
        let Some(index) = id.0.checked_sub(1).map(|n| n as usize) else {
            return;
        };
        if index >= self.m.count() {
            return;
        }
        if index == UNDO {
            if let Some(previous) = self.history.borrow_mut().pop() {
                self.m.restore(&previous);
            }
            return;
        }
        if index == AB {
            let old = usize::from(self.norm(AB) > 0.5);
            let new = usize::from(v.get() > 0.5);
            if old != new {
                let mut banks = self.banks.borrow_mut();
                banks[old] = self.m.snapshot();
                self.m.restore(&banks[new]);
            }
        }
        if index == PRESET {
            let n = (v.get() * 2.).round() as usize;
            let defaults = Model::new();
            let ab = self.norm(AB);
            self.m.restore(&defaults.snapshot());
            self.m.p[AB].set_normalized(ab);
            if n == 1 {
                self.m.p[DRIVE].set_value(3.);
                self.m.p[RES].set_value(0.2);
                self.m.p[HARSH].set_value(0.4);
                for b in 0..4 {
                    self.m.p[BAND + b * STRIDE + 2].set_value(0.25);
                }
            } else if n == 2 {
                self.m.p[DRIVE].set_value(14.);
                self.m.p[CRUSH].set_value(0.6);
                self.m.p[BLEND].set_value(0.65);
                self.m.p[VOICE].set_normalized(0.5);
                for b in 0..4 {
                    self.m.p[BAND + b * STRIDE].set_value(0.6);
                    self.m.p[BAND + b * STRIDE + 3].set_value(-26.);
                }
            }
        }
        self.m.p[index].set_normalized(v.get());
    }
    fn end(&self, id: ParamId) {
        if id.0 == UNDO as u32 + 1 {
            return;
        }
        self.depth.set(self.depth.get().saturating_sub(1));
        if self.depth.get() == 0 {
            if let Some(before) = self.start.borrow_mut().take() {
                if before != self.m.snapshot() {
                    let mut history = self.history.borrow_mut();
                    if history.len() == 64 {
                        history.remove(0);
                    }
                    history.push(before);
                }
            }
        }
    }
    fn tap(&self, _: stave_face::TapId) -> f64 {
        0.
    }
}
fn fx(hz: f64) -> f64 {
    58. + (hz / 20.).ln() / 1000_f64.ln() * 756.
}
fn panel(s: &mut Scene, x: f64, y: f64, w: f64, h: f64) {
    s.fill(
        rr(x, y, w, h, 4.),
        Brush::Linear {
            from: pt(x, y),
            to: pt(x, y + h),
            stops: vec![(0., c(0xdededd)), (1., c(0xe6e6e3))],
        },
    );
    s.stroke(rr(x, y, w, h, 4.), Stroke::new(c(0xcdcecf), 0.8));
}
fn power(s: &mut Scene, x: f64, y: f64, on: bool) {
    s.stroke(
        Path::arc(pt(x, y), 6., -1., 4.14, false),
        Stroke::round(c(if on { INK } else { RULE }), 1.3),
    );
    line(s, x, y - 9., x, y - 1., if on { INK } else { RULE }, 1.3);
}
fn triangle(s: &mut Scene, x: f64, y: f64, up: bool) {
    let d = if up { -2. } else { 2. };
    s.stroke(
        Path::polyline(&[pt(x - 2., y - d), pt(x, y + d), pt(x + 2., y - d)]),
        Stroke::round(c(MUTED), 0.9),
    );
}
fn dial(s: &mut Scene, x: f64, y: f64, r: f64, n: f64, label: &str, value: &str, enabled: bool) {
    center(s, x, y - r - 21., label, 14., INK);
    for (extra, alpha) in [(5., 0.025), (3., 0.04), (1., 0.10)] {
        s.solid(
            Path::circle(pt(x, y + 3.), r + extra),
            Color::rgba(0., 0., 0., alpha),
        );
    }
    s.fill(
        Path::circle(pt(x, y), r),
        Brush::Linear {
            from: pt(x - r, y - r),
            to: pt(x + r, y + r),
            stops: vec![(0., c(0x42454a)), (0.6, c(0x303338)), (1., c(0x25282e))],
        },
    );
    s.stroke(Path::circle(pt(x, y), r), Stroke::new(c(0x51545b), 0.7));
    let a = (135. + 270. * n).to_radians();
    s.stroke(
        Path::arc(pt(x, y), r + 5., 135_f64.to_radians(), a, false),
        Stroke::round(c(if enabled { BLUE } else { RULE }), 2.5),
    );
    line(
        s,
        x + a.cos() * r * 0.52,
        y + a.sin() * r * 0.52,
        x + a.cos() * r * 0.82,
        y + a.sin() * r * 0.82,
        0xf4f4ef,
        2.8,
    );
    center(s, x, y + r + 25., value, 15., INK);
}
struct Design {
    b: Vec<Bind>,
}
impl Design {
    fn norm(&self, f: &Frame<'_>, i: usize) -> f64 {
        f.value(self.b[i])
    }
    fn val(&self, f: &Frame<'_>, i: usize) -> f64 {
        f.controller
            .param(self.b[i].id)
            .unwrap()
            .denormalize(self.norm(f, i))
    }
    fn on(&self, f: &Frame<'_>, i: usize) -> bool {
        self.norm(f, i) > 0.5
    }
    fn band(&self, f: &Frame<'_>) -> usize {
        self.val(f, SCOPE).round() as usize
    }
    fn base(&self, f: &Frame<'_>) -> usize {
        BAND + self.band(f) * STRIDE
    }
    fn amount(&self, f: &Frame<'_>, i: usize) -> String {
        let v = self.val(f, i);
        match i {
            DRIVE | TRIM => format!("{v:.1} dB"),
            FOCUS => format!("{:.1} kHz", v / 1000.),
            _ if (BAND..VOICE).contains(&i) => match (i - BAND) % STRIDE {
                0..=2 => format!("{:+.0}", v * 100.),
                3 => format!("{v:.0} dB"),
                4 => format!("{v:.1}:1"),
                _ => format!("{v:.0} ms"),
            },
            _ => format!("{:.0}%", v * 100.),
        }
    }
    fn slider(&self, s: &mut Scene, f: &Frame<'_>, i: usize, x: f64, y: f64, w: f64, on: bool) {
        line(s, x, y, x + w, y, 0xc3c5c8, 5.);
        line(
            s,
            x,
            y,
            x + w * self.norm(f, i),
            y,
            if on { BLUE } else { MUTED },
            4.,
        );
        rect(
            s,
            x + w * self.norm(f, i) - 5.,
            y - 8.,
            10.,
            17.,
            4.,
            0x474b52,
        );
    }
    fn value_box(&self, s: &mut Scene, f: &Frame<'_>, i: usize, x: f64, y: f64, w: f64) {
        rect(s, x, y, w, 27., 5., PAPER);
        s.stroke(rr(x, y, w, 27., 5.), Stroke::new(c(RULE), 0.8));
        center(s, x + w / 2. - 5., y + 18., &self.amount(f, i), 12., INK);
        triangle(s, x + w - 9., y + 9., true);
        triangle(s, x + w - 9., y + 18., false);
    }
    fn eq_gain(&self, f: &Frame<'_>, t: f64) -> f64 {
        (0..3)
            .map(|j| {
                let center = (self.val(f, EQ + j * 2) / 20.).ln() / 1000_f64.ln();
                self.val(f, EQ + j * 2 + 1) * (-((t - center) / 0.09).powi(2)).exp()
            })
            .sum()
    }
    fn cut(&self, f: &Frame<'_>, t: f64) -> f64 {
        if !self.on(f, CLEAN) || self.on(f, BYPASS) {
            return 0.;
        }
        let focus = (self.val(f, FOCUS) / 20.).ln() / 1000_f64.ln();
        self.norm(f, RES)
            * 8.
            * ((-((t - 0.27) / 0.012).powi(2)).exp() + (-((t - 0.76) / 0.014).powi(2)).exp())
            + self.norm(f, HARSH) * 5. * (-((t - focus) / 0.10).powi(2)).exp()
    }
    fn hit(out: &mut Vec<Grab>, x: f64, y: f64, w: f64, h: f64, gesture: Gesture) {
        out.push(Grab {
            area: Area::Rect(Rect { x, y, w, h }),
            gesture,
        });
    }
    fn rotary(&self, out: &mut Vec<Grab>, i: usize, x: f64, y: f64, w: f64, h: f64, travel: f64) {
        Self::hit(
            out,
            x,
            y,
            w,
            h,
            Gesture::Rotary {
                bind: self.b[i],
                travel,
            },
        );
    }
}
impl Part for Design {
    fn reads(&self) -> Reads {
        Reads::params(&self.b)
    }
    fn paint(&self, _: Rect, f: &Frame<'_>, s: &mut Scene) {
        let band = self.band(f);
        let base = self.base(f);
        let enabled = !self.on(f, BYPASS);
        let blue = if enabled { BLUE } else { MUTED };
        let clean = self.on(f, CLEAN) && enabled;
        let shape = self.on(f, SHAPE) && enabled;
        let character = self.on(f, CHARACTER) && enabled;
        let mode = self.val(f, VOICE).round() as usize;
        rect(s, 0., 0., 1200., 800., 0., PAPER);
        text(s, 30., 31., "stave", 23., INK, 500);
        line(s, 114., 15., 114., 34., RULE, 0.8);
        text(s, 140., 31., "Drum Bus", 22., INK, 600);
        let preset = self.val(f, PRESET).round() as usize;
        center(
            s,
            596.,
            29.,
            ["Focused / 01", "Open / 02", "Heavy / 03"][preset],
            13.,
            INK,
        );
        triangle(s, 651., 25., false);
        line(s, 492., 19., 487., 24., INK, 1.3);
        line(s, 487., 24., 492., 29., INK, 1.3);
        line(s, 700., 19., 705., 24., INK, 1.3);
        line(s, 705., 24., 700., 29., INK, 1.3);
        // Native actions: undo, A/B, global bypass.
        s.stroke(
            Path::new().move_to(pt(990., 29.)).cubic_to(
                pt(1005., 31.),
                pt(1006., 14.),
                pt(987., 18.),
            ),
            Stroke::round(c(INK), 1.3),
        );
        line(s, 987., 18., 992., 14., INK, 1.3);
        line(s, 987., 18., 993., 21., INK, 1.3);
        line(s, 1032., 14., 1032., 35., RULE, 0.8);
        text(
            s,
            1052.,
            30.,
            "A",
            13.,
            if self.on(f, AB) { MUTED } else { BLUE },
            600,
        );
        text(s, 1072., 30., "/", 13., MUTED, 400);
        text(
            s,
            1088.,
            30.,
            "B",
            13.,
            if self.on(f, AB) { BLUE } else { MUTED },
            600,
        );
        power(s, 1161., 24., enabled);
        line(s, 16., 49., 1184., 49., RULE, 0.7);
        // One light display system throughout.
        panel(s, 58., 74., 756., 220.);
        for (y, t) in [
            (84., "+12"),
            (135., "+6"),
            (186., "0"),
            (237., "−6"),
            (286., "−12"),
        ] {
            text(s, 24., y + 3., t, 10., MUTED, 400);
            if y == 186. {
                line(s, 59., y, 813., y, 0xc8cacd, 0.6);
            }
        }
        s.clip(rr(58., 74., 756., 220., 4.));
        let spectrum: Vec<_> = (0..=480)
            .map(|i| {
                let t = i as f64 / 480.;
                let weight = 75. * (-((t - 0.14) / 0.085).powi(2)).exp()
                    + 50. * (-((t - 0.39) / 0.23).powi(2)).exp()
                    + 28. * (-((t - 0.78) / 0.17).powi(2)).exp();
                let jag = (t * 231.).sin().abs() * 13. + (t * 653.).sin().abs() * 9.;
                pt(58. + t * 756., 282. - weight - jag)
            })
            .collect();
        let fill = Path::polyline(&spectrum)
            .line_to(pt(814., 293.))
            .line_to(pt(58., 293.))
            .close();
        s.fill(
            fill,
            Brush::Linear {
                from: pt(0., 95.),
                to: pt(0., 294.),
                stops: vec![(0., c(0x93979f)), (1., c(0xc6c8cc))],
            },
        );
        let lo = fx(self.val(f, LOW));
        let hi = fx(self.val(f, HIGH));
        for x in [lo, hi] {
            line(s, x, 77., x, 294., 0xaeb1b8, 0.7);
            rect(s, x - 2., 76., 4., 7., 1., 0x888d96);
        }
        let curve: Vec<_> = (0..=480)
            .map(|i| {
                let t = i as f64 / 480.;
                pt(
                    58. + 756. * t,
                    186. - if enabled {
                        self.eq_gain(f, t) * 8.5
                    } else {
                        0.
                    },
                )
            })
            .collect();
        let reduced: Vec<_> = curve
            .iter()
            .enumerate()
            .map(|(i, p)| pt(p.x, p.y + self.cut(f, i as f64 / 480.) * 8.5))
            .collect();
        let mut shade = Path::polyline(&curve);
        for p in reduced.iter().rev() {
            shade = shade.line_to(*p);
        }
        s.solid(shade.close(), Color::rgba(0.34, 0.36, 0.4, 0.16));
        s.stroke(Path::polyline(&curve), Stroke::round(c(0x42464f), 1.6));
        for j in 0..3 {
            let t = (self.val(f, EQ + j * 2) / 20.).ln() / 1000_f64.ln();
            let x = fx(self.val(f, EQ + j * 2));
            let y = (186.
                - if enabled {
                    self.eq_gain(f, t) * 8.5
                } else {
                    0.
                })
            .clamp(80., 288.);
            s.solid(
                Path::circle(pt(x, y), 5.5),
                c(if j == 1 { blue } else { PAPER }),
            );
            if j != 1 {
                s.stroke(Path::circle(pt(x, y), 5.5), Stroke::new(c(INK), 1.3));
            }
        }
        s.unclip();
        let eqx = fx(self.val(f, EQ + 2));
        let bubblex = (eqx - 65.).clamp(64., 672.);
        let bubbley =
            (186. - self.eq_gain(f, (self.val(f, EQ + 2) / 20.).ln() / 1000_f64.ln()) * 8.5 - 55.)
                .clamp(82., 233.);
        rect(s, bubblex, bubbley, 136., 26., 6., 0xf5f5f2);
        s.stroke(
            rr(bubblex, bubbley, 136., 26., 6.),
            Stroke::new(c(0xcacbd0), 0.6),
        );
        center(
            s,
            bubblex + 68.,
            bubbley + 18.,
            &format!(
                "{:.0} Hz / {:.1} dB",
                self.val(f, EQ + 2),
                self.val(f, EQ + 3)
            ),
            12.,
            INK,
        );
        for (h, t) in [
            (20., "20"),
            (50., "50"),
            (100., "100"),
            (200., "200"),
            (500., "500"),
            (1000., "1k"),
            (2000., "2k"),
            (5000., "5k"),
            (10000., "10k"),
            (20000., "20k"),
        ] {
            center(s, fx(h), 311., t, 10., MUTED);
        }
        for (i, name) in ["FULL", "LOW", "MID", "HIGH"].iter().enumerate() {
            let x = 237. + i as f64 * 121.;
            center(s, x, 343., name, 11., if band == i { INK } else { MUTED });
            if band == i {
                line(s, x - 31., 355., x + 31., 355., blue, 2.2);
            }
            if i < 3 {
                line(s, x + 61., 330., x + 61., 346., RULE, 0.8);
            }
        }
        line(s, 833., 58., 833., 355., RULE, 0.7);
        // Clean: large linear controls, with a shared tonal focus.
        text(s, 853., 81., "Clean", 21., INK, 550);
        rect(s, 1132., 65., 42., 21., 11., 0xd0d2d5);
        s.solid(
            Path::circle(pt(if clean { 1164. } else { 1142. }, 75.5), 10.),
            c(if clean { blue } else { MUTED }),
        );
        line(s, 852., 98., 1177., 98., RULE, 0.7);
        text(s, 857., 124., "Resonance", 14., INK, 450);
        text(s, 1134., 124., &self.amount(f, RES), 14., INK, 450);
        self.slider(s, f, RES, 858., 144., 316., clean);
        text(s, 857., 188., "Harshness", 14., INK, 450);
        text(s, 1134., 188., &self.amount(f, HARSH), 14., INK, 450);
        self.slider(s, f, HARSH, 858., 208., 316., clean);
        text(s, 858., 262., "Focus", 14., INK, 450);
        text(s, 1123., 262., &self.amount(f, FOCUS), 12., INK, 450);
        let pts: Vec<_> = (0..=100)
            .map(|i| {
                let t = i as f64 / 100.;
                pt(
                    918. + t * 173.,
                    278. - (t * std::f64::consts::PI).sin().powi(2) * (10. + 3. * (t * 27.).sin()),
                )
            })
            .collect();
        let fill = Path::polyline(&pts)
            .line_to(pt(1091., 279.))
            .line_to(pt(918., 279.))
            .close();
        s.solid(fill, c(0xb6bac2));
        let focusx = 923. + self.norm(f, FOCUS) * 126.;
        rect(s, focusx, 254., 48., 25., 2., 0xc6d2fa);
        line(s, focusx, 254., focusx, 279., INK, 1.);
        line(s, focusx + 48., 254., focusx + 48., 279., INK, 1.);
        rect(
            s,
            856.,
            309.,
            99.,
            30.,
            5.,
            if self.on(f, DELTA) { 0xdce4fc } else { PAPER },
        );
        s.stroke(rr(856., 309., 99., 30., 5.), Stroke::new(c(RULE), 0.8));
        center(
            s,
            905.,
            329.,
            "Preview Δ",
            12.,
            if self.on(f, DELTA) { BLUE } else { INK },
        );
        line(s, 16., 367., 1184., 367., RULE, 0.8);
        // Shape: envelope macros and explicit compression stay visible together.
        text(s, 28., 396., "Shape", 21., INK, 600);
        line(s, 111., 380., 111., 400., RULE, 0.7);
        text(
            s,
            143.,
            394.,
            ["FULL BUS", "LOW BAND", "MID BAND", "HIGH BAND"][band],
            11.,
            MUTED,
            500,
        );
        panel(s, 28., 417., 674., 80.);
        s.clip(rr(28., 417., 674., 80., 4.));
        let (mut input, mut output, mut gr) = (vec![], vec![], vec![]);
        let punch = self.val(f, base);
        let body = self.val(f, base + 1);
        let tail = self.val(f, base + 2);
        let threshold = self.norm(f, base + 3);
        let ratio = self.val(f, base + 4);
        let attack = self.norm(f, base + 5);
        let release = self.norm(f, base + 6);
        for i in 0..=520 {
            let t = i as f64;
            let phase = (t + 25.) % 113.;
            let a = if phase < 2. {
                phase / 2.
            } else {
                (-(phase - 2.) / 14.).exp()
            };
            let a = a * (0.77 + 0.23 * (t * 2.6).sin().abs());
            let compression = (a - threshold * 0.7).max(0.)
                * (1. - 1. / ratio)
                * (1. - (-phase / (1. + attack * 18.)).exp());
            let shaped = a
                * (1. + punch * 0.4 * (-phase / 6.).exp() + body * 0.35 * (-phase / 28.).exp())
                + tail * 0.05 * (-phase / 65.).exp()
                - compression * 0.35;
            let out = if shape { shaped } else { a };
            let x = 29. + t / 520. * 672.;
            input.push(pt(x, 469. - a * 38.));
            output.push(pt(x, 469. - out * 38.));
            gr.push(pt(
                x,
                475. + if shape {
                    (1. - threshold)
                        * 16.
                        * (1. - 1. / ratio)
                        * (-phase / (10. + release * 60.)).exp()
                } else {
                    0.
                },
            ));
        }
        s.stroke(Path::polyline(&input), Stroke::new(c(0x92969f), 0.8));
        s.stroke(Path::polyline(&output), Stroke::new(c(0x4b5059), 0.9));
        s.stroke(Path::polyline(&gr), Stroke::round(c(blue), 0.9));
        s.unclip();
        for (j, label) in ["Punch", "Body", "Tail"].iter().enumerate() {
            dial(
                s,
                155. + j as f64 * 212.,
                589.,
                46.,
                self.norm(f, base + j),
                label,
                &self.amount(f, base + j),
                shape,
            );
            if j < 2 {
                line(
                    s,
                    264. + j as f64 * 212.,
                    548.,
                    264. + j as f64 * 212.,
                    638.,
                    RULE,
                    0.6,
                );
            }
        }
        line(s, 28., 680., 702., 680., RULE, 0.7);
        for (i, x, label, w) in [
            (base + 3, 29., "Threshold", 84.),
            (base + 4, 234., "Ratio", 65.),
            (base + 5, 403., "Attack", 68.),
            (base + 6, 557., "Release", 75.),
        ] {
            text(s, x, 713., label, 12., INK, 450);
            let bx = x + if i == base + 3 {
                76.
            } else if i == base + 4 {
                43.
            } else {
                49.
            };
            self.value_box(s, f, i, bx, 695., w);
        }
        line(s, 727., 378., 727., 729., RULE, 0.7);
        // Character follows exactly the same surface, type, control and plotting language.
        text(s, 746., 396., "Character", 21., INK, 600);
        for (i, label) in ["Warm", "Bite", "Break"].iter().enumerate() {
            let x = 1014. + i as f64 * 63.;
            center(s, x, 394., label, 12., if mode == i { INK } else { MUTED });
            if mode == i {
                line(s, x - 28., 408., x + 28., 408., blue, 2.);
            }
        }
        dial(
            s,
            820.,
            525.,
            56.,
            self.norm(f, DRIVE),
            "Drive",
            &self.amount(f, DRIVE),
            character,
        );
        line(s, 912., 434., 912., 594., RULE, 0.7);
        panel(s, 932., 436., 240., 155.);
        line(s, 1052., 444., 1052., 584., 0xc7c9cd, 0.7);
        line(s, 939., 513.5, 1165., 513.5, 0xc7c9cd, 0.7);
        let k = 1. + self.norm(f, DRIVE) * 5.;
        let crush = self.norm(f, CRUSH);
        let blend = self.norm(f, BLEND);
        let transfer: Vec<_> = (0..=180)
            .map(|i| {
                let x = i as f64 / 90. - 1.;
                let saturated = match mode {
                    0 => (x * k).tanh(),
                    1 => (x * k).clamp(-0.8, 0.8) / 0.8,
                    _ => (x * k).sin(),
                };
                let smashed = (saturated * (1. + crush * 10.)).tanh();
                let wet = saturated * (1. - crush) + smashed * crush;
                let y = if character {
                    x * (1. - blend) + wet * blend
                } else {
                    x
                };
                pt(940. + i as f64 / 180. * 224., 513.5 - y * 66.)
            })
            .collect();
        s.stroke(Path::polyline(&transfer), Stroke::round(c(0x474c55), 1.9));
        s.solid(Path::circle(pt(1052., 513.5), 4.), c(blue));
        for (i, y, label) in [(CRUSH, 642., "Crush"), (BLEND, 683., "Blend")] {
            text(s, 753., y + 4., label, 14., INK, 450);
            self.slider(s, f, i, 829., y, 286., character);
            text(s, 1148., y + 4., &self.amount(f, i), 13., INK, 450);
        }
        line(s, 16., 736., 1184., 736., RULE, 0.7);
        text(s, 29., 769., "Mix", 15., INK, 600);
        text(s, 86., 769., &self.amount(f, MIX), 14., INK, 450);
        self.slider(s, f, MIX, 147., 764., 343., enabled);
        line(s, 574., 749., 574., 781., RULE, 0.7);
        // Readout-only simulated meters. The trim value is an editable native control.
        for (ch, v) in [(0, 0.75), (1, 0.8)] {
            let y = 756. + ch as f64 * 13.;
            text(
                s,
                650.,
                y + 4.,
                if ch == 0 { "L" } else { "R" },
                10.,
                MUTED,
                450,
            );
            line(s, 675., y, 1088., y, 0xccced2, 5.);
            line(s, 675., y, 675. + 413. * v * self.norm(f, MIX), y, blue, 4.);
        }
        text(s, 1111., 769., &self.amount(f, TRIM), 13., INK, 450);
        text(
            s,
            859.,
            793.,
            "UI prototype · simulated signal · no audio",
            8.,
            MUTED,
            400,
        );
        if self.on(f, DELTA) {
            rect(s, 665., 82., 139., 24., 4., 0xdce4fc);
            center(s, 734., 98., "Δ reduction preview", 10., BLUE);
            let delta: Vec<_> = (0..=240)
                .map(|i| {
                    let t = i as f64 / 240.;
                    pt(58. + 756. * t, 186. + self.cut(f, t) * 8.5)
                })
                .collect();
            s.stroke(Path::polyline(&delta), Stroke::new(c(BLUE), 1.3));
        }
    }
    fn grabs(&self, _: Rect, f: &Frame<'_>, out: &mut Vec<Grab>) {
        let base = self.base(f);
        for (i, x, y, w) in [
            (RES, 858., 144., 316.),
            (HARSH, 858., 208., 316.),
            (FOCUS, 918., 266., 173.),
            (CRUSH, 829., 642., 286.),
            (BLEND, 829., 683., 286.),
            (MIX, 147., 764., 343.),
        ] {
            self.rotary(out, i, x - 8., y - 13., w + 16., 26., w / 2.);
        }
        for (j, x) in [(0, 155.), (1, 367.), (2, 579.)] {
            out.push(Grab {
                area: Area::Circle {
                    c: pt(x, 589.),
                    r: 54.,
                },
                gesture: Gesture::Rotary {
                    bind: self.b[base + j],
                    travel: 200.,
                },
            });
        }
        out.push(Grab {
            area: Area::Circle {
                c: pt(820., 525.),
                r: 64.,
            },
            gesture: Gesture::Rotary {
                bind: self.b[DRIVE],
                travel: 200.,
            },
        });
        for (i, x, w) in [
            (base + 3, 105., 84.),
            (base + 4, 277., 65.),
            (base + 5, 452., 68.),
            (base + 6, 606., 75.),
        ] {
            self.rotary(out, i, x, 695., w, 27., 180.);
        }
        self.rotary(out, TRIM, 1105., 747., 78., 34., 200.);
        for (i, x, y, w, h) in [
            (CLEAN, 1130., 63., 48., 26.),
            (BYPASS, 1144., 9., 33., 33.),
            (DELTA, 856., 309., 99., 30.),
            (AB, 1044., 11., 65., 28.),
            (UNDO, 978., 9., 34., 32.),
        ] {
            Self::hit(out, x, y, w, h, Gesture::Latch { bind: self.b[i] });
        }
        Self::hit(
            out,
            520.,
            9.,
            150.,
            32.,
            Gesture::Stepped {
                bind: self.b[PRESET],
                pitch: 28.,
            },
        );
        Self::hit(
            out,
            476.,
            10.,
            30.,
            30.,
            Gesture::Nudge {
                bind: self.b[PRESET],
                delta: -1,
            },
        );
        Self::hit(
            out,
            690.,
            10.,
            30.,
            30.,
            Gesture::Nudge {
                bind: self.b[PRESET],
                delta: 1,
            },
        );
        for step in 0..4 {
            Self::hit(
                out,
                177. + step as f64 * 121.,
                325.,
                120.,
                33.,
                Gesture::Choose {
                    bind: self.b[SCOPE],
                    step,
                },
            );
        }
        for step in 0..3 {
            Self::hit(
                out,
                983. + step as f64 * 63.,
                378.,
                62.,
                32.,
                Gesture::Choose {
                    bind: self.b[VOICE],
                    step,
                },
            );
        }
        for i in [LOW, HIGH] {
            let x = fx(self.val(f, i));
            self.rotary(out, i, x - 7., 75., 14., 219., 180.);
        }
        for j in 0..3 {
            let t = (self.val(f, EQ + j * 2) / 20.).ln() / 1000_f64.ln();
            let x = fx(self.val(f, EQ + j * 2));
            let y = (186.
                - if self.on(f, BYPASS) {
                    0.
                } else {
                    self.eq_gain(f, t) * 8.5
                })
            .clamp(80., 288.);
            out.push(Grab {
                area: Area::Circle {
                    c: pt(x, y),
                    r: 11.,
                },
                gesture: Gesture::Pad {
                    x: self.b[EQ + j * 2],
                    y: self.b[EQ + j * 2 + 1],
                    area: Rect {
                        x: 58.,
                        y: 84.,
                        w: 756.,
                        h: 204.,
                    },
                },
            });
        }
    }
}
fn face(m: &Model) -> Face {
    Face::new(
        Theme::graphite(),
        leaf(
            Design {
                b: m.p.iter().map(|p| p.bind()).collect(),
            },
            1200.,
            800.,
        ),
    )
}
fn main() {
    let m = Arc::new(Model::new());
    let controller = Control::new(m.clone());
    let face = face(&m);
    if std::env::args().any(|a| a == "--screenshot") {
        #[cfg(target_os = "macos")]
        let fonts = stave_ui_cocoa::text::SystemFonts;
        #[cfg(not(target_os = "macos"))]
        let fonts = stave_font::FontText;
        let mut rt = Runtime::new(face, &fonts);
        let mut canvas = stave_raster::Canvas::new(0, 0);
        #[cfg(target_os = "macos")]
        let mut painter = stave_ui_cocoa::offscreen::CoreText::new(2.);
        #[cfg(not(target_os = "macos"))]
        let mut painter = stave_font::FontText;
        rt.render(&controller, 2., 0., &mut canvas, &mut painter);
        std::fs::write(
            "build/drum-bus-light.png",
            stave_raster::png::encode(&canvas),
        )
        .unwrap();
    } else {
        #[cfg(target_os = "macos")]
        {
            let mut view = stave_ui_cocoa::FaceView::new(face, Box::new(controller));
            view.on_key(|k| {
                if k == 53 {
                    std::process::exit(0);
                }
                None
            });
            stave_ui_cocoa::run_app("Stave Drum Bus — Light · UI prototype, no audio", view);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use stave_face::Mods;
    fn setup() -> (Control, Runtime) {
        let m = Arc::new(Model::new());
        let rt = Runtime::new(face(&m), &stave_font::FontText);
        (Control::new(m), rt)
    }
    fn click(r: &mut Runtime, c: &Control, x: f64, y: f64) {
        assert!(r.pointer_down(c, pt(x, y), Mods::default(), 1));
        r.pointer_up(c);
    }
    fn drag(r: &mut Runtime, c: &Control, x: f64, y: f64, dx: f64, dy: f64) {
        assert!(r.pointer_down(c, pt(x, y), Mods::default(), 1));
        r.pointer_drag(c, pt(x + dx, y + dy), Mods::default());
        r.pointer_up(c);
    }
    #[test]
    fn band_edits_are_isolated_and_compression_is_always_accessible() {
        let (c, mut r) = setup();
        let mid = BAND + 2 * STRIDE;
        let before = c.norm(mid);
        drag(&mut r, &c, 155., 589., 0., -30.);
        assert!(c.norm(mid) > before);
        click(&mut r, &c, 237., 340.);
        assert_eq!(c.m.p[SCOPE].value(), 0.);
        assert_eq!(c.norm(BAND), before);
        drag(&mut r, &c, 485., 706., 0., -20.);
        assert_ne!(c.norm(BAND + 5), c.norm(mid + 5));
    }
    #[test]
    fn undo_ab_and_presets_preserve_editable_state() {
        let (c, mut r) = setup();
        let initial = c.norm(DRIVE);
        drag(&mut r, &c, 820., 525., 0., -40.);
        let changed = c.norm(DRIVE);
        assert!(changed > initial);
        click(&mut r, &c, 1080., 24.);
        assert!((c.norm(DRIVE) - initial).abs() < 1e-6);
        click(&mut r, &c, 1080., 24.);
        assert!((c.norm(DRIVE) - changed).abs() < 1e-6);
        click(&mut r, &c, 995., 24.);
        assert_eq!(c.norm(AB), 1.);
        click(&mut r, &c, 705., 24.);
        assert_eq!(c.m.p[PRESET].value(), 1.);
        assert!((c.m.p[DRIVE].value() - 3.).abs() < 1e-6);
    }
    #[test]
    fn eq_faders_modes_and_reset_work() {
        let (c, mut r) = setup();
        let before = c.norm(EQ + 1);
        drag(&mut r, &c, fx(80.), 169., 25., -20.);
        assert!(c.norm(EQ + 1) > before);
        let before = c.norm(RES);
        drag(&mut r, &c, 858. + 316. * before, 144., 31.6, 0.);
        assert!((c.norm(RES) - before - 0.1).abs() < 1e-5);
        click(&mut r, &c, 1140., 394.);
        assert_eq!(c.m.p[VOICE].value(), 2.);
        click(&mut r, &c, 905., 325.);
        assert_eq!(c.norm(DELTA), 1.);
        drag(&mut r, &c, 820., 525., 0., -30.);
        r.pointer_down(&c, pt(820., 525.), Mods::default(), 2);
        r.pointer_up(&c);
        assert!((c.m.p[DRIVE].value() - 7.).abs() < 1e-6);
    }
}
