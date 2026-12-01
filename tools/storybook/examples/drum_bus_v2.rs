//! Visual proposal only. Render: cargo run -p stave-storybook --example drum_bus
#![allow(clippy::too_many_arguments)] // drawing helpers take a widget's full geometry and state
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
fn main() {
    let mut s = Scene::new();
    rect(&mut s, 0., 0., 1180., 900., 0x151c1f);
    txt(&mut s, 24., 38., "stave", 24., WHITE);
    txt(&mut s, 126., 37., "DRUM BUS", 17., WHITE);
    chip(
        &mut s,
        448.,
        17.,
        244.,
        "Focused punch / open cymbals",
        false,
    );
    chip(&mut s, 842., 17., 46., "A", true);
    chip(&mut s, 894., 17., 46., "B", false);
    chip(&mut s, 964., 17., 82., "Bypass", false);
    panel(&mut s, 24., 68., 1022., 306., "SPECTRUM + EQ", "01");
    txt(&mut s, 570., 98., "IN", 10., MUTED);
    txt(&mut s, 611., 98., "OUT", 10., BLUE);
    chip(&mut s, 688., 80., 108., "EQ: Post", false);
    chip(&mut s, 806., 80., 216., "Multiband   /   3 bands", true);
    let fx = |hz: f64| 66. + (hz / 20.).ln() / (1000_f64).ln() * 934.;
    let low = fx(140.);
    let high = fx(4000.);
    rect(&mut s, low, 120., high - low, 208., 0x2b3030);
    for i in 0..5 {
        let y = 128. + i as f64 * 46.;
        line(&mut s, 66., y, 1000., y, 0x364042, 1.);
        txt(&mut s, 33., y + 4., &format!("{}", 12 - i * 6), 10., MUTED);
    }
    for hz in [
        20., 50., 100., 200., 500., 1000., 2000., 5000., 10000., 20000.,
    ] {
        let x = fx(hz);
        line(&mut s, x, 120., x, 328., 0x303b3e, 1.);
        txt(
            &mut s,
            x - 10.,
            346.,
            &if hz >= 1000. {
                format!("{}k", hz / 1000.)
            } else {
                format!("{hz}")
            },
            10.,
            MUTED,
        );
    }
    let spectrum: Vec<_> = (0..=467)
        .map(|i| {
            let t = i as f64 / 467.;
            let peaks = 75. * (-((t - 0.15) / 0.07).powi(2)).exp()
                + 45. * (-((t - 0.34) / 0.12).powi(2)).exp()
                + 27. * (-((t - 0.7) / 0.15).powi(2)).exp();
            let y = 299. - peaks - 18. * (t * 163.).sin().abs() - 12. * (t * 361.).sin().abs();
            pt(66. + 934. * t, y)
        })
        .collect();
    let fill = Path::polyline(&spectrum)
        .line_to(pt(1000., 328.))
        .line_to(pt(66., 328.))
        .close();
    s.solid(fill, c(0x34494f));
    s.stroke(Path::polyline(&spectrum), Stroke::new(c(0x65848b), 1.));
    let eq: Vec<_> = (0..=467)
        .map(|i| {
            let t = i as f64 / 467.;
            let y = 220. - 17. * (-((t - 0.18) / 0.08).powi(2)).exp()
                + 19. * (-((t - 0.39) / 0.10).powi(2)).exp()
                - 12. * (-((t - 0.76) / 0.19).powi(2)).exp();
            pt(66. + 934. * t, y)
        })
        .collect();
    s.stroke(Path::polyline(&eq), Stroke::round(c(WHITE), 2.));
    for i in [84usize, 182, 355] {
        s.solid(Path::circle(eq[i], 5.), c(WHITE));
        s.solid(Path::circle(eq[i], 2.), c(0x20282b));
    }
    for (x, label) in [(low, "140 Hz"), (high, "4.0 kHz")] {
        line(&mut s, x, 120., x, 328., ORANGE, 1.);
        rect(&mut s, x - 4., 119., 8., 10., ORANGE);
        txt(&mut s, x + 9., 141., label, 11., ORANGE);
    }
    txt(&mut s, 80., 365., "○  EQ nodes", 10., WHITE);
    txt(&mut s, 207., 365., "↕  Crossovers", 10., ORANGE);
    txt(
        &mut s,
        420.,
        365.,
        "Selected EQ   300 Hz   /   −2.5 dB   /   Q 0.8",
        11.,
        MUTED,
    );
    rect(&mut s, 24., 386., 1022., 56., 0x242d30);
    chip(&mut s, 36., 400., 104., "Full bus", false);
    chip(&mut s, 148., 400., 150., "Low   20–140", false);
    chip(&mut s, 306., 400., 180., "Mid   140–4k", true);
    chip(&mut s, 494., 400., 156., "High   4k–20k", false);
    chip(&mut s, 708., 400., 80., "Solo", false);
    chip(&mut s, 796., 400., 100., "Band on", true);
    chip(&mut s, 904., 400., 128., "Link bands", false);
    panel(&mut s, 24., 454., 368., 390., "DYNAMICS", "02");
    txt(&mut s, 272., 484., "MID BAND", 10., ORANGE);
    txt(&mut s, 48., 511., "OUTPUT dB", 9., MUTED);
    for i in 0..5 {
        let x = 68. + i as f64 * 51.;
        let y = 528. + i as f64 * 33.;
        line(&mut s, x, 528., x, 660., 0x364042, 1.);
        line(&mut s, 68., y, 272., y, 0x364042, 1.);
    }
    line(&mut s, 68., 660., 272., 528., 0x697578, 1.);
    let transfer = Path::new()
        .move_to(pt(68., 660.))
        .line_to(pt(165., 597.))
        .quad_to(pt(180., 587.), pt(196., 582.))
        .line_to(pt(272., 565.));
    s.stroke(transfer, Stroke::round(c(ORANGE), 2.5));
    s.solid(Path::circle(pt(180., 589.), 5.), c(ORANGE));
    txt(&mut s, 51., 680., "−48", 9., MUTED);
    txt(&mut s, 160., 680., "−24", 9., MUTED);
    txt(&mut s, 266., 680., "0", 9., MUTED);
    txt(&mut s, 185., 699., "INPUT dB", 9., MUTED);
    txt(&mut s, 293., 536., "GR", 10., MUTED);
    rect(&mut s, 304., 550., 8., 110., 0x394447);
    rect(&mut s, 304., 550., 8., 39., ORANGE);
    txt(&mut s, 290., 682., "−3.2", 12., ORANGE);
    knob(&mut s, 89., 753., "Threshold", "−18 dB", 0.62, ORANGE);
    knob(&mut s, 207., 753., "Ratio", "2.5 : 1", 0.35, ORANGE);
    knob(&mut s, 325., 753., "Knee", "6 dB", 0.35, ORANGE);
    panel(
        &mut s,
        406.,
        454.,
        640.,
        390.,
        "TRANSIENTS + RECOVERY",
        "03",
    );
    txt(&mut s, 916., 484., "MID BAND", 10., ORANGE);
    txt(&mut s, 430., 514., "PEAK LEVEL", 10., MUTED);
    txt(&mut s, 620., 514., "Input", 10., MUTED);
    txt(&mut s, 676., 514., "Output", 10., BLUE);
    txt(&mut s, 935., 514., "2 s history", 10., MUTED);
    for i in 0..4 {
        line(
            &mut s,
            450.,
            535. + i as f64 * 31.,
            1022.,
            535. + i as f64 * 31.,
            0x364042,
            1.,
        );
    }
    txt(&mut s, 421., 541., "0", 9., MUTED);
    txt(&mut s, 415., 601., "−24", 9., MUTED);
    let mut inp = Vec::new();
    let mut out = Vec::new();
    let mut gr = Vec::new();
    for i in 0..=380 {
        let t = i as f64;
        let phase = (t + 23.) % 83.;
        let hit = if phase < 4. {
            phase / 4.
        } else {
            (-(phase - 4.) / 17.).exp()
        };
        let detail = 0.7 + 0.3 * (t * 1.9).sin().abs();
        let level = hit * detail;
        let reduction = if phase < 4. {
            0.
        } else {
            ((phase - 4.) / 6.).min(1.) * (-(phase - 4.) / 32.).exp()
        };
        let x = 450. + t / 380. * 572.;
        inp.push(pt(x, 630. - level * 94.));
        out.push(pt(x, 630. - level * 94. + reduction * 19.));
        gr.push(pt(x, 649. + reduction * 31.));
    }
    s.stroke(Path::polyline(&inp), Stroke::new(c(0x778184), 1.));
    s.stroke(Path::polyline(&out), Stroke::new(c(BLUE), 1.6));
    line(&mut s, 450., 649., 1022., 649., 0x465054, 1.);
    s.stroke(Path::polyline(&gr), Stroke::round(c(ORANGE), 1.8));
    txt(&mut s, 421., 660., "GR", 9., ORANGE);
    txt(&mut s, 450., 699., "−2 s", 9., MUTED);
    txt(&mut s, 731., 699., "−1 s", 9., MUTED);
    txt(&mut s, 997., 699., "Now", 9., MUTED);
    knob(&mut s, 486., 753., "Attack", "25 ms", 0.38, ORANGE);
    knob(&mut s, 640., 753., "Release", "120 ms", 0.52, ORANGE);
    knob(&mut s, 794., 753., "Transient", "+15 %", 0.58, BLUE);
    knob(&mut s, 948., 753., "Sustain", "−10 %", 0.45, BLUE);
    panel(&mut s, 1060., 68., 96., 776., "OUT", "");
    txt(&mut s, 1078., 130., "PEAK", 9., MUTED);
    txt(&mut s, 1078., 154., "−1.2", 19., WHITE);
    txt(&mut s, 1078., 178., "dBFS", 10., MUTED);
    for ch in 0..2 {
        for i in 0..43 {
            rect(
                &mut s,
                1081. + ch as f64 * 20.,
                205. + i as f64 * 8.,
                12.,
                5.,
                if i < 5 + ch * 2 {
                    0x364042
                } else if i < 10 {
                    ORANGE
                } else {
                    0x94b6a1
                },
            );
        }
    }
    txt(&mut s, 1078., 589., "TRIM", 10., MUTED);
    txt(&mut s, 1078., 616., "−0.8 dB", 14., WHITE);
    chip(&mut s, 1070., 642., 76., "Match", true);
    txt(&mut s, 1078., 720., "MIX", 10., MUTED);
    txt(&mut s, 1078., 748., "100 %", 17., WHITE);
    line(&mut s, 1078., 772., 1138., 772., BLUE, 3.);
    s.solid(Path::circle(pt(1138., 772.), 4.), c(WHITE));
    txt(
        &mut s,
        24.,
        877.,
        "STEREO  /  3-BAND PROCESSING",
        10.,
        MUTED,
    );
    txt(
        &mut s,
        390.,
        877.,
        "SPLIT  →  BAND DYNAMICS + TRANSIENTS  →  SUM  →  EQ",
        10.,
        MUTED,
    );
    txt(&mut s, 998., 877., "DESIGN STUDY 02", 10., MUTED);
    let mut canvas = stave_raster::Canvas::new(2360, 1800);
    stave_raster::render(&s, 2., &mut canvas, &mut stave_font::FontText);
    std::fs::write(
        "build/drum-bus-concept-v2.png",
        stave_raster::png::encode(&canvas),
    )
    .unwrap();
}
