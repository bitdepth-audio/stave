//! Visual proposal only. Render: cargo run -p stave-storybook --example drum_bus
use stave_ui::{
    scene::{pt, Family, Font, Path, Scene, Stroke, TextAlign},
    style::Color,
};
fn c(hex: u32) -> Color {
    Color::rgba(
        ((hex >> 16) & 255) as f64 / 255.,
        ((hex >> 8) & 255) as f64 / 255.,
        (hex & 255) as f64 / 255.,
        1.,
    )
}
const WHITE: u32 = 0xe9e9df;
const MUTED: u32 = 0x929b9c;
const ORANGE: u32 = 0xf5ac79;
const BLUE: u32 = 0x8cbfc9;
fn rect(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, col: u32) {
    s.solid(Path::rect(pt(x, y), w, h), c(col));
}
fn line(s: &mut Scene, x: f64, y: f64, x2: f64, y2: f64, col: u32, width: f64) {
    s.stroke(
        Path::polyline(&[pt(x, y), pt(x2, y2)]),
        Stroke::round(c(col), width),
    );
}
fn txt(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, col: u32) {
    s.text_in(
        pt(x, y),
        t,
        size,
        c(col),
        Font::new(Family::Sans, 450).align(TextAlign::Left),
    );
}
fn panel(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, title: &str, n: &str) {
    rect(s, x, y, w, h, 0x20282b);
    rect(s, x, y, w, 1., 0x3a4446);
    txt(s, x + 22., y + 30., n, 11., MUTED);
    txt(s, x + 48., y + 31., title, 15., WHITE);
}
fn chip(s: &mut Scene, x: f64, y: f64, w: f64, t: &str, active: bool) {
    rect(s, x, y, w, 28., if active { 0x414b4c } else { 0x293235 });
    txt(
        s,
        x + 12.,
        y + 19.,
        t,
        12.,
        if active { WHITE } else { MUTED },
    );
}
fn knob(s: &mut Scene, x: f64, y: f64, label: &str, value: &str, v: f64, col: u32) {
    let start = std::f64::consts::PI * 0.75;
    let span = std::f64::consts::PI * 1.5;
    s.stroke(
        Path::arc(pt(x, y), 29., start, start + span, false),
        Stroke::round(c(0x465054), 3.),
    );
    s.stroke(
        Path::arc(pt(x, y), 29., start, start + span * v, false),
        Stroke::round(c(col), 3.),
    );
    s.solid(Path::circle(pt(x, y), 23.), c(0x2b3538));
    let a = start + span * v;
    line(
        s,
        x + a.cos() * 13.,
        y + a.sin() * 13.,
        x + a.cos() * 21.,
        y + a.sin() * 21.,
        WHITE,
        2.,
    );
    s.text(pt(x, y + 51.), label, 13., c(WHITE));
    s.text(pt(x, y + 70.), value, 12., c(MUTED));
}
fn curve(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, col: u32, kind: u8) {
    for i in 0..5 {
        line(
            s,
            x,
            y + i as f64 * h / 4.,
            x + w,
            y + i as f64 * h / 4.,
            0x303b3e,
            1.,
        );
    }
    let points: Vec<_> = (0..=220)
        .map(|i| {
            let t = i as f64 / 220.;
            let z = if kind == 0 {
                if t < 0.08 {
                    t / 0.08
                } else {
                    (-4.2 * (t - 0.08)).exp()
                }
            } else {
                (-3.6 * t).exp()
            };
            pt(x + t * w, y + h - z * h * 0.86)
        })
        .collect();
    let mut fill = Path::polyline(&points);
    fill = fill.line_to(pt(x + w, y + h)).line_to(pt(x, y + h)).close();
    let mut tint = c(col);
    tint.a = 0.07;
    s.solid(fill, tint);
    s.stroke(Path::polyline(&points), Stroke::round(c(col), 2.));
    for i in [18usize, 85, 180] {
        s.solid(Path::circle(points[i], 4.), c(col));
    }
}
fn main() {
    let mut s = Scene::new();
    rect(&mut s, 0., 0., 1180., 790., 0x151c1f);
    txt(&mut s, 26., 39., "stave", 24., WHITE);
    line(&mut s, 107., 20., 107., 45., 0x465054, 1.);
    txt(&mut s, 129., 38., "DRUM BUS", 17., WHITE);
    txt(&mut s, 266., 37., "/  01", 12., MUTED);
    chip(&mut s, 470., 19., 234., "Open room / focused drums", false);
    chip(&mut s, 910., 19., 46., "A", true);
    chip(&mut s, 960., 19., 46., "B", false);
    chip(&mut s, 1024., 19., 130., "Power   /   ON", true);
    panel(&mut s, 24., 69., 1026., 102., "THE KIT", "•");
    txt(&mut s, 810., 99., "INPUT", 10., MUTED);
    txt(&mut s, 875., 99., "SHAPED", 10., ORANGE);
    for i in 0..470 {
        let x = 195. + i as f64 * 1.75;
        let t = (i % 57) as f64;
        let a = (-t / 11.).exp() * 25. * (0.35 + (i as f64 * 2.3).sin().abs() * 0.65);
        line(
            &mut s,
            x,
            130. - a,
            x,
            130. + a,
            if t < 8. { ORANGE } else { 0x687c80 },
            1.,
        );
    }
    txt(&mut s, 46., 141., "Energy / time", 11., MUTED);
    panel(&mut s, 24., 185., 596., 333., "IMPACT", "01");
    chip(&mut s, 403., 201., 87., "Kick", true);
    chip(&mut s, 496., 201., 101., "Snare", false);
    curve(&mut s, 48., 252., 548., 118., ORANGE, 0);
    txt(&mut s, 49., 391., "ATTACK", 10., MUTED);
    txt(&mut s, 267., 391., "BODY", 10., MUTED);
    txt(&mut s, 558., 391., "TAIL", 10., MUTED);
    knob(&mut s, 128., 435., "Punch", "+24 %", 0.66, ORANGE);
    knob(&mut s, 322., 435., "Depth", "+12 %", 0.58, ORANGE);
    knob(&mut s, 516., 435., "Length", "180 ms", 0.42, ORANGE);
    panel(&mut s, 634., 185., 416., 333., "SPACE", "02");
    chip(&mut s, 924., 201., 104., "Listen", false);
    curve(&mut s, 658., 252., 368., 118., BLUE, 1);
    txt(&mut s, 658., 391., "CYMBALS / ROOM", 10., MUTED);
    txt(&mut s, 948., 391., "420 ms", 11., BLUE);
    knob(&mut s, 742., 435., "Decay", "−18 %", 0.38, BLUE);
    knob(&mut s, 940., 435., "Soften", "32 %", 0.32, BLUE);
    panel(&mut s, 24., 532., 734., 204., "TONE", "03");
    txt(&mut s, 535., 562., "240 Hz    −1.8 dB    Q 0.7", 11., MUTED);
    for i in 0..4 {
        line(
            &mut s,
            48.,
            589. + i as f64 * 34.,
            734.,
            589. + i as f64 * 34.,
            0x303b3e,
            1.,
        );
    }
    for (i, t) in ["30", "100", "300", "1k", "3k", "10k", "20k"]
        .iter()
        .enumerate()
    {
        let x = 48. + i as f64 * 112.;
        line(&mut s, x, 583., x, 696., 0x303b3e, 1.);
        txt(&mut s, x, 718., t, 10., MUTED);
    }
    let pts: Vec<_> = (0..=340)
        .map(|i| {
            let t = i as f64 / 340.;
            pt(
                48. + t * 686.,
                643. - 22. * (-((t - 0.15) / 0.10).powi(2)).exp()
                    + 20. * (-((t - 0.4) / 0.12).powi(2)).exp()
                    - 18. * (-((t - 0.78) / 0.21).powi(2)).exp(),
            )
        })
        .collect();
    s.stroke(Path::polyline(&pts), Stroke::round(c(WHITE), 2.));
    for i in [51usize, 136, 265] {
        s.solid(Path::circle(pts[i], 4.), c(ORANGE));
    }
    panel(&mut s, 772., 532., 278., 204., "FINISH", "04");
    for (y, label, val, v) in [(600., "Glue", "20 %", 0.2), (668., "Mix", "100 %", 1.)] {
        txt(&mut s, 796., y, label, 13., WHITE);
        txt(&mut s, 980., y, val, 12., MUTED);
        line(&mut s, 796., y + 20., 1026., y + 20., 0x465054, 3.);
        line(&mut s, 796., y + 20., 796. + 230. * v, y + 20., ORANGE, 3.);
        s.solid(Path::circle(pt(796. + 230. * v, y + 20.), 5.), c(WHITE));
    }
    panel(&mut s, 1064., 69., 92., 667., "OUT", "");
    for ch in 0..2 {
        for i in 0..54 {
            rect(
                &mut s,
                1084. + ch as f64 * 17.,
                150. + i as f64 * 8.,
                10.,
                5.,
                if i < 8 + ch * 2 {
                    0x303b3e
                } else if i < 15 {
                    ORANGE
                } else {
                    0x94b6a1
                },
            );
        }
    }
    txt(&mut s, 1084., 130., "−6 dB", 11., MUTED);
    txt(&mut s, 1084., 618., "−0.8", 18., WHITE);
    txt(&mut s, 1084., 641., "dB trim", 10., MUTED);
    chip(&mut s, 1076., 680., 68., "Match", true);
    txt(&mut s, 26., 768., "STEREO  /  DRUM BUS", 10., MUTED);
    txt(
        &mut s,
        460.,
        768.,
        "IMPACT   →   SPACE   →   TONE   →   FINISH",
        10.,
        MUTED,
    );
    txt(&mut s, 1004., 768., "DESIGN STUDY 01", 10., MUTED);
    let mut canvas = stave_raster::Canvas::new(2360, 1580);
    stave_raster::render(&s, 2., &mut canvas, &mut stave_font::FontText);
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "build/drum-bus-concept.png".into());
    std::fs::write(&out, stave_raster::png::encode(&canvas)).unwrap();
    println!("{out}");
}
