//! Drum bus visual study. Illustrative data; no DSP or interactions are wired.
//! cargo run --offline -p stave-storybook --example drum_bus_v4
#![allow(clippy::too_many_arguments)] // drawing helpers take a widget's full geometry and state
use stave_ui::{
    scene::{pt, Brush, Family, Font, Path, Scene, Stroke, TextAlign},
    style::Color,
};
const TEXT: u32 = 0xf0f0f2;
const MUTED: u32 = 0x929298;
const DIM: u32 = 0x65656e;
const ACCENT: u32 = 0xc6f58a;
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
fn box_(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, r: f64, col: u32) {
    s.solid(rr(x, y, w, h, r), c(col));
}
fn text(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, color: u32, weight: u16) {
    s.text_in(
        pt(x, y),
        t,
        size,
        c(color),
        Font::new(Family::Sans, weight).align(TextAlign::Left),
    );
}
fn line(s: &mut Scene, x: f64, y: f64, xx: f64, yy: f64, color: u32, width: f64) {
    s.stroke(
        Path::polyline(&[pt(x, y), pt(xx, yy)]),
        Stroke::round(c(color), width),
    );
}
fn glow(s: &mut Scene, p: Path) {
    for (w, a) in [(10., 0.025), (6., 0.04), (3., 0.08)] {
        let mut col = c(ACCENT);
        col.a = a;
        s.stroke(p.clone(), Stroke::round(col, w));
    }
}
fn chevron(s: &mut Scene, x: f64, y: f64) {
    s.stroke(
        Path::polyline(&[pt(x - 3., y - 2.), pt(x, y + 1.), pt(x + 3., y - 2.)]),
        Stroke::round(c(MUTED), 1.),
    );
}
fn control(s: &mut Scene, x: f64, y: f64, label: &str, value: &str, unit: &str) {
    text(s, x, y, label, 11., MUTED, 450);
    text(s, x, y + 28., value, 23., TEXT, 450);
    let font = Font::new(Family::Sans, 450).align(TextAlign::Left);
    #[cfg(target_os = "macos")]
    let offset = stave_ui::Fonts::width(&stave_ui_cocoa::text::SystemFonts, value, 23., &font) + 6.;
    #[cfg(not(target_os = "macos"))]
    let offset = stave_font::FontText::width(value, 23., &font) + 6.;
    text(s, x + offset, y + 27., unit, 11., MUTED, 450);
}
fn main() {
    let mut s = Scene::new();
    box_(&mut s, 0., 0., 1120., 750., 0., 0x202023);
    text(&mut s, 26., 36., "stave", 13., MUTED, 550);
    text(&mut s, 92., 38., "Drum Bus", 23., TEXT, 550);
    text(&mut s, 735., 36., "Focused punch", 12., TEXT, 450);
    chevron(&mut s, 858., 32.);
    text(&mut s, 922., 36., "A", 11., TEXT, 600);
    text(&mut s, 950., 36., "B", 11., DIM, 450);
    // A familiar power symbol: one quiet global bypass control.
    s.stroke(
        Path::arc(pt(1080., 31.), 7., -1.0, 4.14, false),
        Stroke::round(c(TEXT), 1.4),
    );
    line(&mut s, 1080., 21., 1080., 29., TEXT, 1.4);
    line(&mut s, 895., 23., 895., 41., 0x404045, 1.);
    // Spectrum is the deepest surface and the dominant visual, with no surrounding toolbar.
    box_(&mut s, 24., 63., 1072., 329., 8., 0x101013);
    s.stroke(rr(24., 63., 1072., 329., 8.), Stroke::new(c(0x38383e), 0.8));
    text(&mut s, 44., 91., "Tone", 12., TEXT, 550);
    text(&mut s, 932., 91., "3 bands", 11., MUTED, 450);
    chevron(&mut s, 986., 87.);
    text(&mut s, 1026., 91., "EQ", 11., TEXT, 500);
    s.solid(Path::circle(pt(1063., 87.), 2.5), c(ACCENT));
    let fx = |hz: f64| 58. + (hz / 20.).ln() / 1000_f64.ln() * 1008.;
    let lo = fx(140.);
    let hi = fx(4000.);
    let field = Path::rect(pt(lo, 111.), hi - lo, 229.);
    s.fill(
        field,
        Brush::Linear {
            from: pt(lo, 111.),
            to: pt(lo, 340.),
            stops: vec![
                (0., Color::rgba(0.77, 0.96, 0.54, 0.)),
                (1., Color::rgba(0.77, 0.96, 0.54, 0.035)),
            ],
        },
    );
    for (y, t) in [(141., "+6"), (218., "0"), (295., "−6")] {
        line(
            &mut s,
            58.,
            y,
            1066.,
            y,
            if y == 218. { 0x303036 } else { 0x1f1f24 },
            0.7,
        );
        text(&mut s, 35., y + 3., t, 9., DIM, 450);
    }
    for (hz, t) in [
        (50., "50"),
        (200., "200"),
        (1000., "1k"),
        (5000., "5k"),
        (20000., "20k"),
    ] {
        let x = fx(hz);
        text(&mut s, x - 8., 338., t, 10., DIM, 450);
    }
    let spectrum: Vec<_> = (0..=650)
        .map(|i| {
            let t = i as f64 / 650.;
            let z = 86. * (-((t - 0.16) / 0.07).powi(2)).exp()
                + 45. * (-((t - 0.35) / 0.12).powi(2)).exp()
                + 22. * (-((t - 0.72) / 0.23).powi(2)).exp();
            pt(
                58. + t * 1008.,
                310. - z - 14. * (t * 220.).sin().abs() - 8. * (t * 551.).sin().abs(),
            )
        })
        .collect();
    let filled = Path::polyline(&spectrum)
        .line_to(pt(1066., 322.))
        .line_to(pt(58., 322.))
        .close();
    s.fill(
        filled,
        Brush::Linear {
            from: pt(0., 180.),
            to: pt(0., 322.),
            stops: vec![(0., c(0x55555e)), (1., c(0x1d1d23))],
        },
    );
    s.stroke(Path::polyline(&spectrum), Stroke::new(c(0x62626d), 0.8));
    let eq: Vec<_> = (0..=650)
        .map(|i| {
            let t = i as f64 / 650.;
            pt(
                58. + t * 1008.,
                218. - 22. * (-((t - 0.19) / 0.09).powi(2)).exp()
                    + 25. * (-((t - 0.39) / 0.11).powi(2)).exp()
                    - 14. * (-((t - 0.77) / 0.21).powi(2)).exp(),
            )
        })
        .collect();
    s.stroke(Path::polyline(&eq), Stroke::round(c(TEXT), 1.7));
    for i in [123usize, 254, 500] {
        let active = i == 254;
        if active {
            s.fill(
                Path::circle(eq[i], 20.),
                Brush::Radial {
                    centre: eq[i],
                    radius: 20.,
                    stops: vec![
                        (0., Color::rgba(0.77, 0.96, 0.54, 0.25)),
                        (1., Color::rgba(0.77, 0.96, 0.54, 0.)),
                    ],
                },
            );
        }
        s.solid(
            Path::circle(eq[i], 4.),
            c(if active { ACCENT } else { TEXT }),
        );
        s.solid(Path::circle(eq[i], 2.), c(0x101013));
    }
    // Quiet crossover lines, with handles different from the EQ's circular nodes.
    for x in [lo, hi] {
        line(&mut s, x, 112., x, 348., 0x49494f, 0.8);
        box_(&mut s, x - 3., 111., 6., 8., 1., 0x929299);
    }
    line(&mut s, 40., 349., 1080., 349., 0x2d2d33, 0.7);
    let bands = [
        (58., lo, "Low", false),
        (lo, hi, "Mid", true),
        (hi, 1066., "High", false),
    ];
    for (x, end, t, active) in bands {
        let mid = (x + end) / 2.;
        if active {
            box_(&mut s, mid - 35., 357., 70., 26., 5., 0x2d3526);
            s.solid(Path::circle(pt(mid - 21., 370.), 2.5), c(ACCENT));
        }
        text(
            &mut s,
            mid - if active { 11. } else { 10. },
            374.,
            t,
            11.,
            if active { ACCENT } else { MUTED },
            500,
        );
    }
    // One contextual dynamics surface instead of two competing cards.
    box_(&mut s, 24., 408., 1072., 266., 8., 0x29292e);
    text(&mut s, 44., 438., "Mid dynamics", 17., TEXT, 500);
    text(&mut s, 169., 437., "140 Hz – 4 kHz", 11., MUTED, 450);
    text(&mut s, 920., 437., "Solo", 11., MUTED, 450);
    text(&mut s, 975., 437., "Link", 11., MUTED, 450);
    for i in 0..3 {
        s.solid(Path::circle(pt(1063. + i as f64 * 5., 433.), 0.9), c(MUTED));
    }
    // A small transfer inset supports the larger amplitude history.
    box_(&mut s, 40., 453., 230., 126., 5., 0x131316);
    line(&mut s, 57., 563., 253., 469., 0x38383f, 0.8);
    line(&mut s, 57., 563., 253., 563., 0x2b2b31, 0.7);
    let transfer = Path::new()
        .move_to(pt(57., 563.))
        .line_to(pt(151., 518.))
        .quad_to(pt(165., 511.), pt(181., 508.))
        .line_to(pt(253., 490.));
    s.stroke(transfer, Stroke::round(c(TEXT), 1.6));
    s.solid(Path::circle(pt(165., 512.), 3.5), c(TEXT));
    text(&mut s, 52., 470., "Out", 9., DIM, 450);
    text(&mut s, 232., 572., "In", 9., DIM, 450);
    box_(&mut s, 282., 453., 798., 126., 5., 0x131316);
    text(&mut s, 298., 470., "Level", 10., MUTED, 450);
    text(&mut s, 1018., 470., "2 s", 10., DIM, 450);
    line(&mut s, 298., 532., 1060., 532., 0x26262c, 0.7);
    let (mut input, mut output, mut gr) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..=610 {
        let t = i as f64;
        let phase = (t + 34.) % 132.;
        let hit = if phase < 3. {
            phase / 3.
        } else {
            (-(phase - 3.) / 17.).exp()
        };
        let hit = hit * (0.77 + 0.23 * (t * 2.6).sin().abs());
        let reduction = if phase < 3. {
            0.
        } else {
            ((phase - 3.) / 8.).min(1.) * (-(phase - 3.) / 40.).exp()
        };
        let x = 298. + t / 610. * 762.;
        input.push(pt(x, 532. - hit * 51.));
        output.push(pt(x, 532. - hit * 51. + reduction * 9.));
        gr.push(pt(x, 548. + reduction * 20.));
    }
    s.stroke(Path::polyline(&input), Stroke::new(c(0x65656f), 0.8));
    s.stroke(Path::polyline(&output), Stroke::new(c(0xd8d8df), 1.2));
    glow(&mut s, Path::polyline(&gr));
    s.stroke(Path::polyline(&gr), Stroke::round(c(ACCENT), 1.3));
    text(&mut s, 1018., 568., "−3.2 dB", 10., ACCENT, 450);
    // Six controls, grouped by purpose, with no permanent decorative slider tracks.
    control(&mut s, 48., 611., "Threshold", "−18", "dB");
    control(&mut s, 160., 611., "Ratio", "2.5", ": 1");
    line(&mut s, 281., 602., 281., 650., 0x404046, 0.7);
    control(&mut s, 310., 611., "Attack", "25", "ms");
    control(&mut s, 458., 611., "Release", "120", "ms");
    line(&mut s, 611., 602., 611., 650., 0x404046, 0.7);
    control(&mut s, 640., 611., "Transient", "+15", "%");
    control(&mut s, 800., 611., "Sustain", "−10", "%");
    // Output is utility, not a competing column. No decorative status text.
    text(&mut s, 28., 719., "Mix", 11., MUTED, 450);
    text(&mut s, 60., 719., "100%", 13., TEXT, 500);
    text(&mut s, 177., 719., "Output", 11., MUTED, 450);
    text(&mut s, 230., 719., "−0.8 dB", 13., TEXT, 500);
    box_(&mut s, 317., 698., 75., 31., 5., 0x303035);
    text(&mut s, 329., 718., "Match", 11., TEXT, 450);
    for j in 0..2 {
        box_(&mut s, 832., 705. + j as f64 * 8., 180., 3., 1., 0x3b3b42);
        box_(
            &mut s,
            832.,
            705. + j as f64 * 8.,
            147. - j as f64 * 8.,
            3.,
            1.,
            0x9999a4,
        );
    }
    text(&mut s, 1028., 719., "−1.2 dB", 12., TEXT, 450);
    let mut canvas = stave_raster::Canvas::new(2240, 1500);
    #[cfg(target_os = "macos")]
    stave_raster::render(
        &s,
        2.,
        &mut canvas,
        &mut stave_ui_cocoa::offscreen::CoreText::new(2.),
    );
    #[cfg(not(target_os = "macos"))]
    stave_raster::render(&s, 2., &mut canvas, &mut stave_font::FontText);
    std::fs::write(
        "build/drum-bus-concept-v4.png",
        stave_raster::png::encode(&canvas),
    )
    .unwrap();
}
