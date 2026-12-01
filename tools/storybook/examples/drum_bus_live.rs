//! Interactive design prototype: real Stave parameters/gestures, simulated signal, no DSP.
//! cargo run --offline -p stave-storybook --example drum_bus_live -- --screenshot
//! cargo run --offline -p stave-storybook --example drum_bus_live
#![allow(clippy::too_many_arguments)] // drawing helpers take a widget's full geometry and state
use stave_core::params::{AnyParam, BoolParam, FloatParam, ParamId, Params, Range, Unit};
use stave_core::{Controller, Normalized};
use stave_face::{
    leaf, Area, Bind, BindParam, Face, Frame, Gesture, Grab, Part, Reads, Runtime, Theme,
};
use stave_ui::{
    layout::Rect,
    scene::{pt, Brush, Family, Font, Path, Scene, Stroke, TextAlign},
    style::Color,
};
use std::sync::Arc;
const WHITE: u32 = 0xf1f0ed;
const SOFT: u32 = 0xa4a4ac;
const DIM: u32 = 0x767681;
const LIME: u32 = 0xc3e69a;
const WARM: u32 = 0xf1b783;
const COOL: u32 = 0xbacbdc;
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
const CHAR: usize = 10;
const SHAPE: usize = 11;
const LOW: usize = 12;
const HIGH: usize = 13;
const EQ: usize = 14;
const BAND: usize = 20;
struct Model {
    p: Vec<Box<dyn AnyParam>>,
}
impl Model {
    fn new() -> Self {
        let mut m = Self { p: vec![] };
        m.float("Resonance", Range::linear(0., 1.), 0.35, Unit::Percent);
        m.float("Harshness", Range::linear(0., 1.), 0.25, Unit::Percent);
        m.float("Focus", Range::log(1500., 12000.), 4200., Unit::Hz);
        m.float("Drive", Range::linear(0., 24.), 7., Unit::Db);
        m.float("Crush", Range::linear(0., 1.), 0.25, Unit::Percent);
        m.float("Blend", Range::linear(0., 1.), 0.4, Unit::Percent);
        m.float("Output", Range::linear(-12., 12.), -0.8, Unit::Db);
        m.float("Mix", Range::linear(0., 1.), 1., Unit::Percent);
        for (n, v) in [
            ("Bypass", false),
            ("Clean", true),
            ("Character", true),
            ("Shape", true),
        ] {
            m.p.push(Box::new(BoolParam::new(
                ParamId(m.p.len() as u32 + 1),
                n,
                v,
            )));
        }
        m.float("Low crossover", Range::log(60., 800.), 140., Unit::Hz);
        m.float("High crossover", Range::log(1000., 10000.), 4000., Unit::Hz);
        for (f, g) in [(80., 2.), (350., -2.5), (8000., 1.5)] {
            m.float("EQ frequency", Range::log(20., 20000.), f, Unit::Hz);
            m.float("EQ gain", Range::linear(-12., 12.), g, Unit::Db);
        }
        for _ in 0..4 {
            m.float("Punch", Range::linear(-1., 1.), 0.3, Unit::Percent);
            m.float("Body", Range::linear(-1., 1.), 0.15, Unit::Percent);
            m.float("Tail", Range::linear(-1., 1.), -0.2, Unit::Percent);
            m.float("Threshold", Range::linear(-48., 0.), -18., Unit::Db);
            m.float("Ratio", Range::linear(1., 10.), 2.5, Unit::Ratio);
            m.float("Release", Range::log(10., 600.), 120., Unit::Ms);
        }
        m
    }
    fn float(&mut self, n: &'static str, r: Range, v: f64, u: Unit) {
        self.p.push(Box::new(
            FloatParam::new(ParamId(self.p.len() as u32 + 1), n, r)
                .default(v)
                .unit(u),
        ));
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
struct Control(Arc<Model>);
#[cfg(test)]
impl Control {
    fn normalized(&self, id: ParamId) -> f64 {
        self.param(id).unwrap().normalized()
    }
}
impl Controller for Control {
    fn tap(&self, _: stave_face::TapId) -> f64 {
        0.
    }
    fn param(&self, id: ParamId) -> Option<&dyn AnyParam> {
        id.0.checked_sub(1)
            .and_then(|i| self.0.by_index(i as usize))
    }
    fn begin(&self, _: ParamId) {}
    fn end(&self, _: ParamId) {}
    fn set(&self, id: ParamId, v: Normalized) {
        if let Some(p) = self.param(id) {
            p.set_normalized(v.get());
        }
    }
}
fn c(v: u32) -> Color {
    Color::rgba(
        ((v >> 16) & 255) as f64 / 255.,
        ((v >> 8) & 255) as f64 / 255.,
        (v & 255) as f64 / 255.,
        1.,
    )
}
fn rr(x: f64, y: f64, w: f64, h: f64, r: f64) -> Path {
    Path::new()
        .move_to(pt(x + r, y))
        .line_to(pt(x + w - r, y))
        .quad_to(pt(x + w, y), pt(x + w, y + r))
        .line_to(pt(x + w, y + h - r))
        .quad_to(pt(x + w, y + h), pt(x + w - r, y + h))
        .line_to(pt(x + r, y + h))
        .quad_to(pt(x, y + h), pt(x, y + h - r))
        .line_to(pt(x, y + r))
        .quad_to(pt(x, y), pt(x + r, y))
        .close()
}
fn rect(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, r: f64, col: u32) {
    s.solid(rr(x, y, w, h, r), c(col));
}
fn text(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, col: u32, weight: u16) {
    s.text_in(
        pt(x, y),
        t,
        size,
        c(col),
        Font::new(Family::Sans, weight).align(TextAlign::Left),
    );
}
fn center(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, col: u32) {
    s.text_in(pt(x, y), t, size, c(col), Font::new(Family::Sans, 450));
}
fn line(s: &mut Scene, x: f64, y: f64, x2: f64, y2: f64, col: u32, w: f64) {
    s.stroke(
        Path::polyline(&[pt(x, y), pt(x2, y2)]),
        Stroke::round(c(col), w),
    );
}
fn card(s: &mut Scene, x: f64, y: f64, w: f64, h: f64) {
    rect(s, x, y + 2., w, h, 9., 0x101013);
    s.fill(
        rr(x, y, w, h, 9.),
        Brush::Linear {
            from: pt(x, y),
            to: pt(x, y + h),
            stops: vec![(0., c(0x303035)), (1., c(0x26262b))],
        },
    );
    s.stroke(rr(x, y, w, h, 9.), Stroke::new(c(0x3a3a40), 0.65));
}
fn power(s: &mut Scene, x: f64, y: f64, on: bool, col: u32) {
    s.stroke(
        Path::arc(pt(x, y), 6., -1.0, 4.14, false),
        Stroke::round(c(if on { col } else { DIM }), 1.3),
    );
    line(s, x, y - 8., x, y - 1., if on { col } else { DIM }, 1.3);
}
fn dial(s: &mut Scene, x: f64, y: f64, r: f64, v: f64, label: &str, value: &str, col: u32) {
    s.solid(Path::circle(pt(x, y + 3.), r + 2.), c(0x101013));
    s.fill(
        Path::circle(pt(x, y), r),
        Brush::Linear {
            from: pt(x, y - r),
            to: pt(x, y + r),
            stops: vec![(0., c(0x48484f)), (0.45, c(0x303036)), (1., c(0x242429))],
        },
    );
    s.stroke(Path::circle(pt(x, y), r), Stroke::new(c(0x55555d), 0.7));
    let start = std::f64::consts::PI * 0.75;
    let end = start + std::f64::consts::PI * 1.5 * v;
    s.stroke(
        Path::arc(
            pt(x, y),
            r + 7.,
            start,
            start + std::f64::consts::PI * 1.5,
            false,
        ),
        Stroke::round(c(0x46464e), 2.5),
    );
    s.stroke(
        Path::arc(pt(x, y), r + 7., start, end, false),
        Stroke::round(c(col), 2.5),
    );
    line(
        s,
        x + end.cos() * r * 0.55,
        y + end.sin() * r * 0.55,
        x + end.cos() * r * 0.85,
        y + end.sin() * r * 0.85,
        WHITE,
        2.,
    );
    center(s, x, y + r + 26., label, 12., WHITE);
    center(s, x, y + r + 46., value, 12., col);
}
struct Design {
    b: Vec<Bind>,
}
impl Design {
    fn norm(&self, f: &Frame<'_>, i: usize) -> f64 {
        f.value(self.b[i])
    }
    fn value(&self, f: &Frame<'_>, i: usize) -> f64 {
        f.controller
            .param(self.b[i].id)
            .unwrap()
            .denormalize(self.norm(f, i))
    }
    fn on(&self, f: &Frame<'_>, i: usize) -> bool {
        self.norm(f, i) > 0.5
    }
    fn amount(&self, f: &Frame<'_>, i: usize) -> String {
        let v = self.value(f, i);
        match i {
            DRIVE | TRIM => format!("{v:.1} dB"),
            FOCUS => format!("{:.1} kHz", v / 1000.),
            _ if i >= BAND && (i - BAND) % 6 == 3 => format!("{v:.0} dB"),
            _ if i >= BAND && (i - BAND) % 6 == 4 => format!("{v:.1}:1"),
            _ if i >= BAND && (i - BAND) % 6 == 5 => format!("{v:.0} ms"),
            _ => format!("{:.0}%", v * 100.),
        }
    }
    fn dial(
        &self,
        s: &mut Scene,
        f: &Frame<'_>,
        i: usize,
        x: f64,
        y: f64,
        r: f64,
        label: &str,
        col: u32,
    ) {
        dial(s, x, y, r, self.norm(f, i), label, &self.amount(f, i), col);
    }
    fn switch(&self, s: &mut Scene, f: &Frame<'_>, i: usize, x: f64, y: f64, col: u32) {
        power(s, x, y, self.on(f, i), col);
    }
    fn slider(
        &self,
        s: &mut Scene,
        f: &Frame<'_>,
        i: usize,
        x: f64,
        y: f64,
        w: f64,
        label: &str,
        col: u32,
    ) {
        text(s, x, y - 15., label, 11., SOFT, 450);
        let t = self.amount(f, i);
        text(s, x + w - 60., y - 15., &t, 11., WHITE, 450);
        line(s, x, y, x + w, y, 0x111115, 5.);
        line(s, x, y, x + w * self.norm(f, i), y, col, 2.);
        rect(
            s,
            x + w * self.norm(f, i) - 4.,
            y - 6.,
            8.,
            12.,
            2.,
            0xe6e5df,
        );
    }
    fn rotary(&self, out: &mut Vec<Grab>, i: usize, x: f64, y: f64, r: f64) {
        out.push(Grab {
            area: Area::Circle {
                c: pt(x, y),
                r: r + 10.,
            },
            gesture: Gesture::Rotary {
                bind: self.b[i],
                travel: 200.,
            },
        });
    }
    fn slider_grab(&self, out: &mut Vec<Grab>, i: usize, x: f64, y: f64, w: f64) {
        out.push(Grab {
            area: Area::Rect(Rect {
                x: x - 8.,
                y: y - 10.,
                w: w + 16.,
                h: 20.,
            }),
            gesture: Gesture::Rotary {
                bind: self.b[i],
                travel: w / 2.,
            },
        });
    }
}
fn fx(hz: f64) -> f64 {
    52. + (hz / 20.).ln() / 1000_f64.ln() * 648.
}
impl Part for Design {
    fn reads(&self) -> Reads {
        Reads::params(&self.b)
    }
    fn paint(&self, _r: Rect, f: &Frame<'_>, s: &mut Scene) {
        let band = f.page(1).min(3) as usize;
        let compress = f.page(2) == 1;
        let mode = f.page(3).min(2);
        let base = BAND + band * 6;
        let bypass = self.on(f, BYPASS);
        let clean = self.on(f, CLEAN) && !bypass;
        let shape = self.on(f, SHAPE) && !bypass;
        let character = self.on(f, CHAR) && !bypass;
        rect(s, 0., 0., 1120., 790., 0., 0x1b1b1f);
        text(s, 24., 36., "stave", 13., SOFT, 500);
        text(s, 91., 38., "Drum Bus", 24., WHITE, 550);
        text(s, 262., 36., "/", 18., DIM, 400);
        text(s, 287., 36., "Character processor", 12., SOFT, 400);
        text(s, 893., 35., "UI PROTOTYPE", 9., DIM, 500);
        power(s, 1080., 30., !bypass, WHITE);
        // Tone / band work area.
        rect(s, 24., 64., 704., 296., 9., 0x0e0f12);
        s.stroke(rr(24., 64., 704., 296., 9.), Stroke::new(c(0x37373d), 0.7));
        text(s, 44., 92., "Tone", 14., WHITE, 500);
        text(s, 529., 91., "Drag EQ nodes", 10., DIM, 400);
        rect(
            s,
            640.,
            75.,
            68.,
            26.,
            5.,
            if band == 0 { 0x33343a } else { 0x1c1d22 },
        );
        center(
            s,
            674.,
            92.,
            "Full bus",
            10.,
            if band == 0 { WHITE } else { SOFT },
        );
        let low = fx(self.value(f, LOW));
        let high = fx(self.value(f, HIGH));
        if band > 0 {
            let (x, end) = match band {
                1 => (52., low),
                2 => (low, high),
                _ => (high, 700.),
            };
            let mut tint = c(LIME);
            tint.a = 0.035;
            s.solid(Path::rect(pt(x, 116.), end - x, 185.), tint);
        }
        for (y, t) in [(143., "+6"), (208., "0"), (273., "−6")] {
            line(s, 52., y, 700., y, 0x25262c, 0.7);
            text(s, 33., y + 3., t, 8., DIM, 400);
        }
        let focus = (self.value(f, FOCUS) / 20.).ln() / 1000_f64.ln();
        let res = if clean { self.norm(f, RES) } else { 0. };
        let harsh = if clean { self.norm(f, HARSH) } else { 0. };
        let sp: Vec<_> = (0..=420)
            .map(|i| {
                let t = i as f64 / 420.;
                let a = 58. * (-((t - 0.2) / 0.13).powi(2)).exp()
                    + 30. * (-((t - 0.5) / 0.15).powi(2)).exp();
                let ring = 22. * (-((t - 0.38) / 0.008).powi(2)).exp()
                    + 32. * (-((t - 0.56) / 0.009).powi(2)).exp();
                let noise = 12. * (t * 193.).sin().abs() + 6. * (t * 491.).sin().abs();
                pt(52. + t * 648., 282. - a - ring - noise)
            })
            .collect();
        let fill = Path::polyline(&sp)
            .line_to(pt(700., 298.))
            .line_to(pt(52., 298.))
            .close();
        s.fill(
            fill,
            Brush::Linear {
                from: pt(0., 180.),
                to: pt(0., 298.),
                stops: vec![(0., c(0x4b4e57)), (1., c(0x1c1d23))],
            },
        );
        s.stroke(Path::polyline(&sp), Stroke::new(c(0x575b67), 0.8));
        let curve: Vec<_> = (0..=420)
            .map(|i| {
                let t = i as f64 / 420.;
                let mut gain = 0.;
                for j in 0..3 {
                    let center = (self.value(f, EQ + j * 2) / 20.).ln() / 1000_f64.ln();
                    gain += self.value(f, EQ + j * 2 + 1) * (-((t - center) / 0.095).powi(2)).exp();
                }
                pt(52. + t * 648., 208. - gain * 6.5)
            })
            .collect();
        let reduced: Vec<_> = curve
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let t = i as f64 / 420.;
                let cut = res
                    * 42.
                    * ((-((t - 0.38) / 0.013).powi(2)).exp()
                        + (-((t - 0.56) / 0.013).powi(2)).exp())
                    + harsh * 30. * (-((t - focus) / 0.12).powi(2)).exp();
                pt(p.x, p.y + cut)
            })
            .collect();
        let mut reduction = Path::polyline(&curve);
        for p in reduced.iter().rev() {
            reduction = reduction.line_to(*p);
        }
        let mut tint = c(COOL);
        tint.a = 0.16;
        s.solid(reduction.close(), tint);
        s.stroke(Path::polyline(&reduced), Stroke::round(c(0x778d9f), 1.));
        s.stroke(Path::polyline(&curve), Stroke::round(c(WHITE), 1.6));
        for j in 0..3 {
            let x = fx(self.value(f, EQ + j * 2));
            let y = 208. - self.value(f, EQ + j * 2 + 1) * 6.5;
            s.solid(Path::circle(pt(x, y), 4.), c(WHITE));
            s.solid(Path::circle(pt(x, y), 2.), c(0x101115));
        }
        for x in [low, high] {
            line(s, x, 113., x, 307., 0x4b4d55, 0.8);
            rect(s, x - 3., 111., 6., 9., 1., 0x9699a5);
        }
        for (h, t) in [
            (50., "50"),
            (200., "200"),
            (1000., "1k"),
            (5000., "5k"),
            (20000., "20k"),
        ] {
            text(s, fx(h) - 9., 315., t, 9., DIM, 400);
        }
        for (i, x, end, label) in [
            (1, 52., low, "Low"),
            (2, low, high, "Mid"),
            (3, high, 700., "High"),
        ] {
            let mid = (x + end) / 2.;
            if band == i {
                rect(s, mid - 30., 326., 60., 24., 5., 0x2e3627);
            }
            center(
                s,
                mid,
                342.,
                label,
                11.,
                if band == i { LIME } else { SOFT },
            );
        }
        // Clean: two clear, tactile controls with a focus fader.
        card(s, 744., 64., 352., 296.);
        text(s, 766., 93., "Clean", 18., WHITE, 500);
        self.switch(s, f, CLEAN, 1071., 86., COOL);
        let clean_color = if clean { COOL } else { DIM };
        self.dial(s, f, RES, 836., 184., 32., "Resonance", clean_color);
        self.dial(s, f, HARSH, 1006., 184., 32., "Harshness", clean_color);
        self.slider(
            s,
            f,
            FOCUS,
            774.,
            323.,
            292.,
            "Harshness focus",
            clean_color,
        );
        // Shape: envelope and compressor share the same scope and band selection.
        card(s, 24., 376., 704., 342.);
        text(s, 44., 407., "Shape", 18., WHITE, 500);
        text(
            s,
            108.,
            406.,
            ["Full bus", "Low band", "Mid band", "High band"][band],
            11.,
            LIME,
            450,
        );
        rect(s, 454., 389., 226., 28., 5., 0x19191e);
        rect(
            s,
            456. + if compress { 111. } else { 0. },
            391.,
            109.,
            24.,
            4.,
            0x404047,
        );
        center(
            s,
            510.,
            407.,
            "Envelope",
            11.,
            if compress { SOFT } else { WHITE },
        );
        center(
            s,
            622.,
            407.,
            "Compress",
            11.,
            if compress { WHITE } else { SOFT },
        );
        self.switch(s, f, SHAPE, 703., 400., LIME);
        rect(s, 44., 431., 664., 98., 5., 0x101115);
        let amount = if shape { self.value(f, base) } else { 0. };
        let body = if shape { self.value(f, base + 1) } else { 0. };
        let tail = if shape { self.value(f, base + 2) } else { 0. };
        let threshold = self.norm(f, base + 3);
        let ratio = self.value(f, base + 4);
        let release = self.norm(f, base + 5);
        let (mut input, mut output, mut gr) = (vec![], vec![], vec![]);
        for i in 0..=420 {
            let phase = (i as f64 + 25.) % 100.;
            let h = if phase < 2. {
                phase / 2.
            } else {
                (-(phase - 2.) / (12. + band as f64 * 3.)).exp()
            };
            let a = h * (0.77 + 0.23 * (i as f64 * 2.6).sin().abs());
            let x = 56. + i as f64 / 420. * 640.;
            input.push(pt(x, 492. - a * 46.));
            let peak = if !shape {
                a
            } else if compress {
                a - (a - threshold * 0.7).max(0.) * (1. - 1. / ratio)
            } else {
                a * (1. + amount * 0.5 * (-phase / 6.).exp() + body * 0.5 * (-phase / 30.).exp())
                    + tail * 0.06 * (-phase / 70.).exp()
            };
            output.push(pt(x, (492. - peak * 46.).clamp(442., 496.)));
            gr.push(pt(
                x,
                507. + if compress && shape {
                    (1. - threshold)
                        * 15.
                        * (1. - 1. / ratio)
                        * (-phase / (15. + release * 65.)).exp()
                } else {
                    0.
                },
            ));
        }
        s.stroke(Path::polyline(&input), Stroke::new(c(0x565b65), 0.9));
        s.stroke(
            Path::polyline(&output),
            Stroke::new(c(if shape { LIME } else { DIM }), 1.3),
        );
        if compress {
            s.stroke(Path::polyline(&gr), Stroke::new(c(WARM), 1.));
        }
        text(
            s,
            56.,
            521.,
            if compress {
                "Gain reduction"
            } else {
                "Input / shaped"
            },
            9.,
            DIM,
            400,
        );
        let labels = if compress {
            ["Threshold", "Ratio", "Release"]
        } else {
            ["Punch", "Body", "Tail"]
        };
        for j in 0..3 {
            self.dial(
                s,
                f,
                base + j + if compress { 3 } else { 0 },
                148. + j as f64 * 228.,
                592.,
                36.,
                labels[j],
                if shape { LIME } else { DIM },
            );
        }
        // Character: saturation voice + parallel crush, with a large primary drive dial.
        card(s, 744., 376., 352., 342.);
        text(s, 766., 407., "Character", 18., WHITE, 500);
        self.switch(s, f, CHAR, 1071., 400., WARM);
        rect(s, 764., 427., 312., 28., 5., 0x18181d);
        for (i, name) in ["Warm", "Bite", "Break"].iter().enumerate() {
            if mode == i as u32 {
                rect(s, 766. + i as f64 * 104., 429., 100., 24., 4., 0x514236);
            }
            center(
                s,
                816. + i as f64 * 104.,
                446.,
                name,
                11.,
                if mode == i as u32 { WARM } else { SOFT },
            );
        }
        rect(s, 766., 469., 310., 49., 4., 0x141419);
        let drive = self.norm(f, DRIVE);
        let crush = self.norm(f, CRUSH);
        let blend = self.norm(f, BLEND);
        let curve: Vec<_> = (0..=160)
            .map(|i| {
                let t = i as f64 / 160.;
                let v = (t * std::f64::consts::TAU * 2.).sin();
                let k = 1. + drive * 6.;
                let wet = match mode {
                    0 => (v * k).tanh(),
                    1 => (v * k).clamp(-0.8, 0.8) / 0.8,
                    _ => (v * k).sin(),
                };
                let smashed = (wet * (1. + crush * 12.)).tanh();
                let stepped = wet * (1. - crush) + smashed * crush;
                let z = if character {
                    v * (1. - blend) + stepped * blend
                } else {
                    v
                };
                pt(777. + t * 288., 493. - z * 16.)
            })
            .collect();
        s.stroke(
            Path::polyline(&curve),
            Stroke::round(c(if character { WARM } else { DIM }), 1.3),
        );
        self.dial(
            s,
            f,
            DRIVE,
            841.,
            578.,
            36.,
            "Drive",
            if character { WARM } else { DIM },
        );
        self.dial(
            s,
            f,
            CRUSH,
            1004.,
            578.,
            27.,
            "Crush",
            if character { WARM } else { DIM },
        );
        self.slider(
            s,
            f,
            BLEND,
            780.,
            696.,
            280.,
            "Blend",
            if character { WARM } else { DIM },
        );
        // Real global faders; no decorative fake output meters.
        self.slider(s, f, MIX, 44., 767., 190., "Mix", WHITE);
        self.slider(s, f, TRIM, 292., 767., 190., "Output", WHITE);
        text(
            s,
            697.,
            752.,
            "Drag controls · Shift for fine · double-click resets",
            10.,
            DIM,
            400,
        );
        text(s, 872., 772., "Simulated signal / no audio", 10., SOFT, 400);
    }
    fn grabs(&self, _r: Rect, f: &Frame<'_>, out: &mut Vec<Grab>) {
        let band = f.page(1).min(3) as usize;
        let base = BAND + band * 6 + if f.page(2) == 1 { 3 } else { 0 };
        for (i, x, y, r) in [
            (RES, 836., 184., 32.),
            (HARSH, 1006., 184., 32.),
            (DRIVE, 841., 578., 36.),
            (CRUSH, 1004., 578., 27.),
        ] {
            self.rotary(out, i, x, y, r);
        }
        for j in 0..3 {
            self.rotary(out, base + j, 148. + j as f64 * 228., 592., 36.);
        }
        for (i, x, y, w) in [
            (FOCUS, 774., 323., 292.),
            (BLEND, 780., 696., 280.),
            (MIX, 44., 767., 190.),
            (TRIM, 292., 767., 190.),
        ] {
            self.slider_grab(out, i, x, y, w);
        }
        for (i, x, y) in [
            (BYPASS, 1080., 30.),
            (CLEAN, 1071., 86.),
            (SHAPE, 703., 400.),
            (CHAR, 1071., 400.),
        ] {
            out.push(Grab {
                area: Area::Circle {
                    c: pt(x, y),
                    r: 14.,
                },
                gesture: Gesture::Latch { bind: self.b[i] },
            });
        }
        let low = fx(self.value(f, LOW));
        let high = fx(self.value(f, HIGH));
        for (page, x, end) in [(1, 52., low), (2, low, high), (3, high, 700.)] {
            out.push(Grab {
                area: Area::Rect(Rect {
                    x,
                    y: 324.,
                    w: end - x,
                    h: 30.,
                }),
                gesture: Gesture::Page { key: 1, page },
            });
        }
        out.push(Grab {
            area: Area::Rect(Rect {
                x: 640.,
                y: 75.,
                w: 68.,
                h: 26.,
            }),
            gesture: Gesture::Page { key: 1, page: 0 },
        });
        for (page, x) in [(0, 454.), (1, 566.)] {
            out.push(Grab {
                area: Area::Rect(Rect {
                    x,
                    y: 389.,
                    w: 112.,
                    h: 28.,
                }),
                gesture: Gesture::Page { key: 2, page },
            });
        }
        for page in 0..3 {
            out.push(Grab {
                area: Area::Rect(Rect {
                    x: 764. + page as f64 * 104.,
                    y: 427.,
                    w: 104.,
                    h: 28.,
                }),
                gesture: Gesture::Page { key: 3, page },
            });
        }
        for (i, x) in [(LOW, low), (HIGH, high)] {
            out.push(Grab {
                area: Area::Rect(Rect {
                    x: x - 8.,
                    y: 108.,
                    w: 16.,
                    h: 192.,
                }),
                gesture: Gesture::Rotary {
                    bind: self.b[i],
                    travel: 220.,
                },
            });
        }
        for j in 0..3 {
            let x = fx(self.value(f, EQ + j * 2));
            let y = 208. - self.value(f, EQ + j * 2 + 1) * 6.5;
            out.push(Grab {
                area: Area::Circle {
                    c: pt(x, y),
                    r: 10.,
                },
                gesture: Gesture::Pad {
                    x: self.b[EQ + j * 2],
                    y: self.b[EQ + j * 2 + 1],
                    area: Rect {
                        x: 52.,
                        y: 130.,
                        w: 648.,
                        h: 156.,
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
            1120.,
            790.,
        ),
    )
}
fn main() {
    let m = Arc::new(Model::new());
    let controller = Control(m.clone());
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
            "build/drum-bus-live.png",
            stave_raster::png::encode(&canvas),
        )
        .unwrap();
    } else {
        #[cfg(target_os = "macos")]
        {
            let mut view = stave_ui_cocoa::FaceView::new(face, Box::new(controller));
            view.on_key(|key| {
                if key == 53 {
                    std::process::exit(0);
                }
                None
            });
            stave_ui_cocoa::run_app("Stave Drum Bus — interactive UI prototype · no audio", view);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use stave_face::Mods;
    fn click(rt: &mut Runtime, c: &Control, x: f64, y: f64) {
        rt.pointer_down(c, pt(x, y), Mods::default(), 1);
        rt.pointer_up(c);
    }
    #[test]
    fn controls_edit_independent_band_parameters_and_modes() {
        let m = Arc::new(Model::new());
        let c = Control(m.clone());
        let mut rt = Runtime::new(face(&m), &stave_font::FontText);
        let before = c.normalized(ParamId(BAND as u32 + 1));
        rt.pointer_down(&c, pt(148., 592.), Mods::default(), 1);
        rt.pointer_drag(&c, pt(148., 552.), Mods::default());
        rt.pointer_up(&c);
        assert!(c.normalized(ParamId(BAND as u32 + 1)) > before);
        click(&mut rt, &c, 400., 339.);
        assert_eq!(rt.page(1), 2);
        let id = ParamId((BAND + 12) as u32 + 1);
        let mid_before = c.normalized(id);
        rt.pointer_down(&c, pt(148., 592.), Mods::default(), 1);
        rt.pointer_drag(&c, pt(148., 562.), Mods::default());
        rt.pointer_up(&c);
        assert!(c.normalized(id) > mid_before);
        assert!((c.normalized(ParamId(BAND as u32 + 1)) - before - 0.2).abs() < 1e-6);
        click(&mut rt, &c, 620., 403.);
        assert_eq!(rt.page(2), 1);
        assert!(
            matches!(rt.grab_at(&c,pt(148.,592.)).unwrap().1,Gesture::Rotary{bind,..}if bind.id==ParamId((BAND+12+3)as u32+1))
        );
        click(&mut rt, &c, 1020., 440.);
        assert_eq!(rt.page(3), 2);
    }
    #[test]
    fn eq_drag_reset_and_bypass_are_real_gestures() {
        let m = Arc::new(Model::new());
        let c = Control(m.clone());
        let mut rt = Runtime::new(face(&m), &stave_font::FontText);
        let id = ParamId(EQ as u32 + 2);
        let before = c.normalized(id);
        let x = fx(80.);
        rt.pointer_down(&c, pt(x, 195.), Mods::default(), 1);
        rt.pointer_drag(&c, pt(x + 30., 165.), Mods::default());
        rt.pointer_up(&c);
        assert!(c.normalized(id) > before);
        click(&mut rt, &c, 1080., 30.);
        assert_eq!(c.normalized(ParamId(BYPASS as u32 + 1)), 1.);
        let id = ParamId(DRIVE as u32 + 1);
        rt.pointer_down(&c, pt(841., 584.), Mods::default(), 1);
        rt.pointer_drag(&c, pt(841., 530.), Mods::default());
        rt.pointer_up(&c);
        rt.pointer_down(&c, pt(841., 584.), Mods::default(), 2);
        rt.pointer_up(&c);
        assert!((c.normalized(id) - 7. / 24.).abs() < 1e-6);
    }
}
