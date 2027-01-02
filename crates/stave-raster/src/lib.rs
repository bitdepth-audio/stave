//! `stave-raster` — Stave's portable software renderer. It draws a Scene
//! (the one vector vocabulary every Stave picture is made of) into a
//! premultiplied RGBA8 pixel buffer, identically on every platform; the
//! platform's only jobs are to show the buffer and to paint TEXT (fonts
//! are the one thing left to the OS — see [`TextPainter`]).
//!
//! * `path.rs` — flattening (lines, curves, CG-convention arcs) to px.
//! * `coverage.rs` — exact-area anti-aliasing (signed-area accumulation,
//!   nonzero winding).
//! * `stroke.rs` — strokes as outlines (mitered joins; butt, round and
//!   square caps).
//! * here — the op loop and compositing: solid, linear- and
//!   radial-gradient fills (gradients interpolate in the encoded colour
//!   space and extend both ends, as CoreGraphics does), source-over in
//!   encoded space, images (bilinear, box-filtered past 2× minification,
//!   premultiplied; an image drawn 1:1 is a straight copy), and clips
//!   (what a clip holds draws into a layer, composited down through the
//!   clip's coverage at `Unclip`).
//!
//! Coordinates: scenes are y-DOWN in points; `render` scales by the
//! backing factor. Pure Rust, no unsafe, no platform code.

#![forbid(unsafe_code)]

use std::vec;
use std::vec::Vec;

use stave_ui::scene::{Brush, FillRule, Font, Image, Op, Pt, Scene};
use stave_ui::style::Color;

mod box_text;
mod coverage;
mod path;
pub mod png;
mod stroke;

use coverage::Mask;

pub use box_text::BoxText;

/// A premultiplied RGBA8 pixel buffer, row 0 at the top. Its pixels
/// are always exactly `w × h × 4` bytes: the size changes only through
/// [`new`](Self::new), [`reset`](Self::reset) and
/// [`copy_from`](Self::copy_from).
pub struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![0; w * h * 4],
        }
    }

    /// Width in pixels.
    pub fn w(&self) -> usize {
        self.w
    }

    /// Height in pixels.
    pub fn h(&self) -> usize {
        self.h
    }

    /// The pixels, row by row: `w × h` premultiplied RGBA8.
    pub fn pixels(&self) -> &[u8] {
        &self.px
    }

    /// The pixels, writable (never resizable).
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.px
    }

    /// Become a copy of `other` (reusing the allocation).
    pub fn copy_from(&mut self, other: &Canvas) {
        self.w = other.w;
        self.h = other.h;
        self.px.clear();
        self.px.extend_from_slice(&other.px);
    }

    /// Clear to transparent (reuses the allocation when sizes match).
    pub fn reset(&mut self, w: usize, h: usize) {
        if self.w != w || self.h != h {
            *self = Self::new(w, h);
        } else {
            self.px.fill(0);
        }
    }
}

/// The platform's text: draw `text` into `canvas`, its line centred on
/// `at.x` with its baseline at `at.y` (device px), at `size` px, in
/// `color`. A painter draws straight into the buffer, so text keeps its
/// place in the paint order.
pub trait TextPainter {
    /// One line at `at` (px, baseline anchor), `size` in px.
    fn text(
        &mut self,
        canvas: &mut Canvas,
        at: Pt,
        text: &str,
        size: f64,
        color: Color,
        font: &Font,
    );

    /// The advance of `text` at `size` px in `font`, px (what
    /// [`Op::Text`]'s `fit` is measured with).
    fn width(&self, text: &str, size: f64, font: &Font) -> f64;
}

/// No text (headless tests of everything else; [`BoxText`] paints
/// deterministic stand-in glyphs).
pub struct NoText;
impl TextPainter for NoText {
    fn text(&mut self, _: &mut Canvas, _: Pt, _: &str, _: f64, _: Color, _: &Font) {}
    fn width(&self, _: &str, _: f64, _: &Font) -> f64 {
        0.0
    }
}

/// Draw `scene` (points, y-down) into `canvas` at `scale` px per point.
pub fn render(scene: &Scene, scale: f64, canvas: &mut Canvas, text: &mut dyn TextPainter) {
    // Each open clip: a layer the ops inside it draw into, and the clip's
    // coverage (None: the clip is off the canvas, so nothing shows).
    let mut clips: Vec<(Canvas, Option<Mask>)> = Vec::new();
    // A clip holding only fills and strokes (no text, image or clip of
    // its own) draws straight onto what is under it: an axis-aligned
    // rect cuts their outlines, any other path's coverage multiplies
    // theirs. No layer to clear and composite.
    let mut direct: Option<Direct> = None;
    for (index, op) in scene.ops.iter().enumerate() {
        match op {
            Op::Clip { path } => {
                let polys: Vec<Vec<Pt>> = path::flatten(path, scale)
                    .into_iter()
                    .map(|p| p.pts)
                    .collect();
                if direct.is_none() && only_shapes_until_unclip(&scene.ops[index + 1..]) {
                    direct = Some(match axis_rect(&polys) {
                        Some(r) => Direct::Rect(r),
                        None => Direct::Mask(mask(&polys, canvas.w, canvas.h)),
                    });
                } else {
                    let coverage = mask(&polys, canvas.w, canvas.h);
                    clips.push((clip_layer(canvas.w, canvas.h, coverage.as_ref()), coverage));
                }
            }
            Op::Unclip if direct.is_some() => direct = None,
            Op::Unclip => unclip(canvas, &mut clips),
            op => {
                let target = match clips.last_mut() {
                    Some((layer, _)) => layer,
                    None => &mut *canvas,
                };
                match &direct {
                    None => draw(op, scale, target, text, Within::All),
                    Some(Direct::Rect(r)) => draw(op, scale, target, text, Within::Rect(*r)),
                    Some(Direct::Mask(Some(m))) => draw(op, scale, target, text, Within::Mask(m)),
                    // The clip is off the canvas: nothing inside shows.
                    Some(Direct::Mask(None)) => {}
                }
            }
        }
    }
    while !clips.is_empty() {
        unclip(canvas, &mut clips);
    }
}

/// An open clip that draws straight onto what is under it.
enum Direct {
    /// An axis-aligned rect (device px).
    Rect((f64, f64, f64, f64)),
    /// Any other path's coverage (None: off the canvas).
    Mask(Option<Mask>),
}

/// The clip a drawing op is in, as it reaches the op.
#[derive(Clone, Copy)]
enum Within<'a> {
    /// None (or one with its own layer, composited at `Unclip`).
    All,
    /// An axis-aligned rect (device px): shapes are cut to it.
    Rect((f64, f64, f64, f64)),
    /// A clip's coverage, multiplying the shape's.
    Mask(&'a Mask),
}

/// Whether the ops up to the next `Unclip` (or the scene's end) are all
/// fills and strokes.
fn only_shapes_until_unclip(ops: &[Op]) -> bool {
    for op in ops {
        match op {
            Op::Unclip => return true,
            Op::Fill { .. } | Op::Stroke { .. } => {}
            Op::Text { .. } | Op::Image { .. } | Op::Clip { .. } => return false,
        }
    }
    true
}

/// One drawing op (not a clip) into `canvas`.
fn draw(op: &Op, scale: f64, canvas: &mut Canvas, text: &mut dyn TextPainter, within: Within) {
    let (cut, clip) = match within {
        Within::All => (None, None),
        Within::Rect(r) => (Some(r), None),
        Within::Mask(m) => (None, Some(m)),
    };
    let cut = |polys: Vec<Vec<Pt>>| match cut {
        Some(r) => clip_polys(polys, r),
        None => polys,
    };
    match op {
        Op::Fill { path, brush, rule } => {
            let polys: Vec<Vec<Pt>> = path::flatten(path, scale)
                .into_iter()
                .map(|p| p.pts)
                .collect();
            fill(canvas, &cut(polys), brush, scale, *rule, clip);
        }
        Op::Stroke { path, stroke } => {
            let polys = cut(stroke::stroke(
                &path::flatten(path, scale),
                stroke.width * scale,
                stroke.cap,
            ));
            fill(
                canvas,
                &polys,
                &Brush::Solid(stroke.color),
                scale,
                FillRule::NonZero,
                clip,
            );
        }
        Op::Text {
            at,
            text: s,
            size,
            color,
            font,
            fit,
        } => {
            let px = size * scale;
            let shown = match fit {
                Some(w) => std::borrow::Cow::Owned(stave_ui::scene::elide(s, w * scale, &|t| {
                    text.width(t, px, font)
                })),
                None => std::borrow::Cow::Borrowed(s.as_str()),
            };
            text.text(
                canvas,
                Pt {
                    x: at.x * scale,
                    y: at.y * scale,
                },
                &shown,
                px,
                *color,
                font,
            );
        }
        Op::Image { at, w, h, image } => draw_image(
            canvas,
            image,
            at.x * scale,
            at.y * scale,
            w * scale,
            h * scale,
        ),
        Op::Clip { .. } | Op::Unclip => {}
    }
}

/// The coverage of polygons (device px) on a `w × h` canvas.
fn mask(polys: &[Vec<Pt>], w: usize, h: usize) -> Option<Mask> {
    let mut mask = Mask::new(coverage::bounds(polys)?, w, h)?;
    for p in polys {
        mask.polygon(p);
    }
    mask.finish();
    Some(mask)
}

/// The device rect `(x0, y0, x1, y1)` when `polys` is one axis-aligned
/// rectangle (a face's usual clip, a `Path::rect`).
fn axis_rect(polys: &[Vec<Pt>]) -> Option<(f64, f64, f64, f64)> {
    let [poly] = polys else {
        return None;
    };
    if poly.len() != 4 {
        return None;
    }
    for i in 0..4 {
        let (a, b) = (poly[i], poly[(i + 1) % 4]);
        if a.x != b.x && a.y != b.y {
            return None;
        }
    }
    let b = coverage::bounds(polys)?;
    (b.0 < b.2 && b.1 < b.3).then_some(b)
}

/// `polys` cut to the device rect `r` (Sutherland–Hodgman, one side at
/// a time). Inside the rect every point keeps its winding, so filling
/// the cut polygons covers exactly the part of the shape the rect
/// holds, each edge pixel by that part's area; where a concave shape
/// leaves the rect and comes back, the cut runs along the rect's side
/// both ways and those edges cancel.
fn clip_polys(polys: Vec<Vec<Pt>>, r: (f64, f64, f64, f64)) -> Vec<Vec<Pt>> {
    let (x0, y0, x1, y1) = r;
    let mut out = Vec::with_capacity(polys.len());
    for mut poly in polys {
        // Each side: which coordinate it bounds, its value, and whether
        // inside is above it.
        for (on_x, edge, above) in [
            (true, x0, true),
            (true, x1, false),
            (false, y0, true),
            (false, y1, false),
        ] {
            let at = |p: Pt| if on_x { p.x } else { p.y };
            let inside = |p: Pt| if above { at(p) >= edge } else { at(p) <= edge };
            let mut cut = Vec::with_capacity(poly.len() + 4);
            for i in 0..poly.len() {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                if inside(a) {
                    cut.push(a);
                }
                if inside(a) != inside(b) {
                    let t = (edge - at(a)) / (at(b) - at(a));
                    cut.push(Pt {
                        x: a.x + (b.x - a.x) * t,
                        y: a.y + (b.y - a.y) * t,
                    });
                }
            }
            poly = cut;
            if poly.is_empty() {
                break;
            }
        }
        if poly.len() >= 3 {
            out.push(poly);
        }
    }
    out
}

std::thread_local! {
    /// Clip layers kept for the next clip on this thread: a layer is
    /// canvas-sized, and allocating (and zeroing) one per clip per frame
    /// cost more than drawing what the clip holds.
    static LAYERS: core::cell::RefCell<Vec<Canvas>> = const { core::cell::RefCell::new(Vec::new()) };
}

/// A `w × h` layer for a clip, clear where `coverage` reaches (the only
/// pixels its unclip reads): reused from [`LAYERS`] when one fits.
fn clip_layer(w: usize, h: usize, coverage: Option<&Mask>) -> Canvas {
    let reused = LAYERS.with(|layers| {
        let mut layers = layers.borrow_mut();
        let found = layers.iter().position(|l| l.w == w && l.h == h);
        found.map(|i| layers.swap_remove(i))
    });
    let Some(mut layer) = reused else {
        return Canvas::new(w, h);
    };
    if let Some(m) = coverage {
        let (x0, y0) = (m.x0 as usize, m.y0 as usize);
        for row in y0..y0 + m.h {
            layer.px[(row * w + x0) * 4..(row * w + x0 + m.w) * 4].fill(0);
        }
    }
    layer
}

/// Close the innermost clip: its layer goes down onto what is under it
/// (the next clip's layer, or the canvas) through the clip's coverage.
fn unclip(canvas: &mut Canvas, clips: &mut Vec<(Canvas, Option<Mask>)>) {
    let Some((layer, mask)) = clips.pop() else {
        return;
    };
    let Some(mask) = mask else {
        LAYERS.with(|layers| layers.borrow_mut().push(layer));
        return;
    };
    let under = match clips.last_mut() {
        Some((l, _)) => l,
        None => canvas,
    };
    let cw = under.w;
    for my in 0..mask.h {
        let row = mask.row(my);
        let at = row.0 * cw * 4;
        composite_each(under, row, None, |x| {
            let p = &layer.px[at + x * 4..at + x * 4 + 4];
            [p[0], p[1], p[2], p[3]].map(|c| u32::from(c) << 8)
        });
    }
    LAYERS.with(|layers| layers.borrow_mut().push(layer));
}

#[inline]
fn to8(v: f64) -> f64 {
    (v.clamp(0.0, 1.0) * 255.0).round()
}

/// Source-over one premultiplied pixel (components 0..255 as f32), in
/// 16.16 fixed point: `dst = src + dst × (255 − a) / 255`, one rounding
/// at the end (no float `round` per channel).
#[inline]
fn over(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    const ONE: f32 = 65_536.0;
    let k = ((255.0 - a.clamp(0.0, 255.0)) * (ONE / 255.0)) as u32;
    for (c, s) in [r, g, b, a].into_iter().enumerate() {
        let v = ((s.max(0.0) * ONE) as u32 + u32::from(dst[c]) * k + 32_768) >> 16;
        dst[c] = v.min(255) as u8;
    }
}

/// Coverage 0..1 as 0..=65536, the one float conversion a composited
/// pixel costs (NaN covers nothing).
#[inline]
fn cov16(cov: f32) -> u32 {
    (cov.clamp(0.0, 1.0) * 65_536.0) as u32
}

/// A colour premultiplied, in 8.8 fixed point (each component
/// 0..=255 × 256, alpha last): what [`over_fixed`] takes.
fn premul88(c: Color) -> [u32; 4] {
    let a = c.a.clamp(0.0, 1.0);
    [to8(c.r), to8(c.g), to8(c.b), 255.0].map(|v| (v * a * 256.0).round() as u32)
}

/// Source-over one pixel in integers: `src` premultiplied 8.8
/// ([`premul88`]) scaled by coverage `cov` (0..=65536), so
/// `dst = src × cov + dst × (255 − a) / 255` in 16.16, one rounding at
/// the end. Nothing overflows: a component times full coverage is at
/// most 65280 × 65536 < 2³², and the sum at most 2 × 255 × 65536.
#[inline]
fn over_fixed(dst: &mut [u8], src: [u32; 4], cov: u32) {
    let (s, k) = scaled(src, cov);
    if dst[3] == 255 {
        blend_opaque(dst, s, k);
    } else {
        blend(dst, s, k);
    }
}

/// `src` (8.8) at coverage `cov` as 16.16 components, and the share of
/// the destination that shows through, `(255 − a) / 255` in 16.16.
#[inline]
fn scaled(src: [u32; 4], cov: u32) -> ([u32; 4], u32) {
    let s = src.map(|c| (c * cov) >> 8);
    (s, (255 * 65_536 - s[3]) / 255)
}

/// `dst = s + dst × k` ([`scaled`]'s pair), rounded once.
#[inline]
fn blend(dst: &mut [u8], s: [u32; 4], k: u32) {
    for (d, s) in dst.iter_mut().zip(s) {
        *d = ((s + u32::from(*d) * k + 32_768) >> 16).min(255) as u8;
    }
}

/// Source-over onto an already opaque destination. Its alpha remains
/// opaque, so only the three colour channels need to be composited.
#[inline]
fn blend_opaque(dst: &mut [u8], s: [u32; 4], k: u32) {
    for (d, s) in dst[..3].iter_mut().zip(s) {
        *d = ((s + u32::from(*d) * k + 32_768) >> 16).min(255) as u8;
    }
}

/// The part of a row of coverage a clip lets show.
struct Covered<'a> {
    /// Its first canvas column.
    lo: usize,
    /// The shape's coverage from there.
    cov: &'a [f32],
    /// The clip's coverage of the same columns, if there is a clip.
    clip: Option<&'a [f32]>,
}

/// A row of coverage (canvas row `y`, `cov[0]` at canvas column `x`)
/// within the `clip`. None when nothing on the row shows.
#[inline]
fn row_cover<'a>(
    (y, x, cov): (usize, usize, &'a [f32]),
    clip: Option<&'a Mask>,
) -> Option<Covered<'a>> {
    let (mut lo, mut hi) = (x, x + cov.len());
    let mut clip_row = None;
    if let Some(c) = clip {
        let cy = y.wrapping_sub(c.y0 as usize);
        if cy >= c.h {
            return None;
        }
        let (cx0, (cf, cl)) = (c.x0 as usize, c.span(cy));
        lo = lo.max(cx0 + cf);
        hi = hi.min(cx0 + cl);
        if hi > lo {
            clip_row = Some(&c.cov[cy * c.w + lo - cx0..cy * c.w + hi - cx0]);
        }
    }
    if hi <= lo {
        return None;
    }
    Some(Covered {
        lo,
        cov: &cov[lo - x..hi - x],
        clip: clip_row,
    })
}

/// Composite a row of coverage ([`Mask::rows`]) onto `canvas` in one
/// colour `src` (8.8 premultiplied), through its coverage times the
/// `clip`'s. A fully covered pixel costs a store when the colour is
/// opaque, and a blend with the colour's terms worked out once when it
/// is not.
#[inline]
fn composite_one(
    canvas: &mut Canvas,
    row: (usize, usize, &[f32]),
    clip: Option<&Mask>,
    src: [u32; 4],
) {
    let y = row.0;
    let Some(Covered {
        lo,
        cov,
        clip: clip_row,
    }) = row_cover(row, clip)
    else {
        return;
    };
    if src[3] == 0 {
        return;
    }
    let opaque = (src[3] == 255 << 8).then(|| src.map(|v| (v >> 8) as u8));
    let (full_s, full_k) = scaled(src, 65_536);
    let put = |px: &mut [u8], c: f32| {
        if c >= 1.0 {
            match opaque {
                Some(bytes) => px.copy_from_slice(&bytes),
                None => blend(px, full_s, full_k),
            }
        } else {
            let q = cov16(c);
            if q != 0 {
                over_fixed(px, src, q);
            }
        }
    };
    let base = (y * canvas.w + lo) * 4;
    let dst = canvas.px[base..base + cov.len() * 4].chunks_exact_mut(4);
    match clip_row {
        None => dst.zip(cov).for_each(|(px, &c)| put(px, c)),
        Some(k) => dst
            .zip(cov.iter().zip(k))
            .for_each(|(px, (&c, &k))| put(px, c * k)),
    }
}

/// Composite a row of coverage ([`Mask::rows`]) onto `canvas`: each
/// pixel gets `src(x)` (8.8 premultiplied, `x` the canvas column)
/// through its coverage times the `clip`'s.
#[inline]
fn composite_each(
    canvas: &mut Canvas,
    row: (usize, usize, &[f32]),
    clip: Option<&Mask>,
    mut src: impl FnMut(usize) -> [u32; 4],
) {
    let y = row.0;
    let Some(Covered {
        lo,
        cov,
        clip: clip_row,
    }) = row_cover(row, clip)
    else {
        return;
    };
    let base = (y * canvas.w + lo) * 4;
    let dst = canvas.px[base..base + cov.len() * 4].chunks_exact_mut(4);
    for (i, (px, &c)) in dst.zip(cov).enumerate() {
        let c = match clip_row {
            Some(k) => c * k[i],
            None => c,
        };
        let q = cov16(c);
        if q == 0 {
            continue;
        }
        let s = src(lo + i);
        if q == 65_536 && s[3] == 255 << 8 {
            px.copy_from_slice(&s.map(|v| (v >> 8) as u8));
        } else if s[3] != 0 {
            over_fixed(px, s, q);
        }
    }
}

/// A gradient sampled at 256 points along its axis (premultiplied 8.8,
/// [`premul88`]): one table per fill, so a pixel costs a lookup, not a
/// search through the stops.
fn gradient_lut(stops: &[(f64, Color)]) -> [[u32; 4]; 256] {
    core::array::from_fn(|i| premul88(gradient_at(stops, i as f64 / 255.0)))
}

/// The colour of a linear gradient at `t` (stops interpolated in the
/// encoded space; extended at both ends).
fn gradient_at(stops: &[(f64, Color)], t: f64) -> Color {
    if stops.is_empty() {
        return Color::rgba(0.0, 0.0, 0.0, 0.0);
    }
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let ((t0, c0), (t1, c1)) = (w[0], w[1]);
        if t <= t1 {
            let u = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            return Color::rgba(
                c0.r + (c1.r - c0.r) * u,
                c0.g + (c1.g - c0.g) * u,
                c0.b + (c1.b - c0.b) * u,
                c0.a + (c1.a - c0.a) * u,
            );
        }
    }
    stops[stops.len() - 1].1
}

/// Fill polygons (device px) with a brush (gradient ends in points).
fn fill(
    canvas: &mut Canvas,
    polys: &[Vec<Pt>],
    brush: &Brush,
    scale: f64,
    rule: FillRule,
    clip: Option<&Mask>,
) {
    let Some(b) = coverage::bounds(polys) else {
        return;
    };
    let Some(mut mask) = Mask::new(b, canvas.w, canvas.h) else {
        return;
    };
    for p in polys {
        mask.polygon(p);
    }
    match brush {
        Brush::Solid(c) => {
            let src = premul88(*c);
            mask.rows(rule, |y, x, cov| {
                composite_one(canvas, (y, x, cov), clip, src)
            });
        }
        Brush::Radial {
            centre,
            radius,
            stops,
        } => {
            let (cx, cy) = (centre.x * scale, centre.y * scale);
            let inv = 1.0 / (radius * scale).max(1e-12);
            let lut = gradient_lut(stops);
            mask.rows(rule, |y, x, cov| {
                let py = y as f64 + 0.5;
                composite_each(canvas, (y, x, cov), clip, |x| {
                    let t = (x as f64 + 0.5 - cx).hypot(py - cy) * inv;
                    lut[(t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize]
                });
            });
        }
        Brush::Linear { from, to, stops } => {
            let (fx, fy) = (from.x * scale, from.y * scale);
            let (dx, dy) = (to.x * scale - fx, to.y * scale - fy);
            let len2 = (dx * dx + dy * dy).max(1e-12);
            let lut = gradient_lut(stops);
            let at = |t: f64| lut[(t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize];
            mask.rows(rule, |y, x, cov| {
                // t is linear in x: its value on this row plus a step per
                // pixel; a vertical gradient (no step) is one colour a row.
                let (row_t, step) = ((y as f64 + 0.5 - fy) * dy / len2, dx / len2);
                if step == 0.0 {
                    composite_one(canvas, (y, x, cov), clip, at(row_t));
                } else {
                    composite_each(canvas, (y, x, cov), clip, |x| {
                        at(row_t + (x as f64 + 0.5 - fx) * step)
                    });
                }
            });
        }
    }
}

/// Draw a premultiplied image into the device rect (x, y, w, h):
/// bilinear sampling, box-filtered past 2× minification; a
/// pixel-aligned 1:1 draw is a straight blend.
fn draw_image(canvas: &mut Canvas, img: &Image, x: f64, y: f64, w: f64, h: f64) {
    let (iw, ih) = (img.px_w as usize, img.px_h as usize);
    if iw == 0 || ih == 0 || img.rgba.len() < iw * ih * 4 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let (cw, ch) = (canvas.w as i64, canvas.h as i64);
    // An image drawn at its own pixel size (a bake, a sprite rendered at
    // the device scale) lands on the pixel grid: a fractional origin is
    // rounded, not resampled — a half-pixel bilinear shift would only
    // blur it, at the cost of four reads and a float blend a pixel.
    let one_to_one = (w - iw as f64).abs() < 1e-6 && (h - ih as f64).abs() < 1e-6;
    let (x, y) = if one_to_one {
        (x.round(), y.round())
    } else {
        (x, y)
    };
    let (x0, y0) = ((x.floor() as i64).max(0), (y.floor() as i64).max(0));
    let (x1, y1) = (
        ((x + w).ceil() as i64).min(cw),
        ((y + h).ceil() as i64).min(ch),
    );
    if one_to_one {
        // The common case (a face's bake, a sprite at its own size),
        // row by row: runs of opaque pixels are one bulk copy, the rest
        // blend in integer source-over.
        let (ox, oy) = (x as i64, y as i64);
        let (cx0, cx1) = (x0.max(ox), x1.min(ox + iw as i64));
        if cx1 <= cx0 {
            return;
        }
        let n = (cx1 - cx0) as usize;
        for py in y0.max(oy)..y1.min(oy + ih as i64) {
            let srow = ((py - oy) as usize * iw + (cx0 - ox) as usize) * 4;
            let drow = ((py * cw + cx0) * 4) as usize;
            let src = &img.rgba[srow..srow + n * 4];
            let dst = &mut canvas.px[drow..drow + n * 4];
            let mut i = 0;
            while i < n {
                // An opaque run: copy it whole.
                let start = i;
                while i < n && src[i * 4 + 3] == 255 {
                    i += 1;
                }
                if i > start {
                    dst[start * 4..i * 4].copy_from_slice(&src[start * 4..i * 4]);
                }
                // A translucent run: blend.
                while i < n && src[i * 4 + 3] != 255 {
                    let a = src[i * 4 + 3];
                    if a != 0 {
                        let k = 255 - u32::from(a);
                        for c in 0..4 {
                            let v = u32::from(src[i * 4 + c])
                                + (u32::from(dst[i * 4 + c]) * k + 127) / 255;
                            dst[i * 4 + c] = v.min(255) as u8;
                        }
                    }
                    i += 1;
                }
            }
        }
        return;
    }
    let (sx, sy) = (iw as f64 / w, ih as f64 / h);
    // Past 2× minification a pixel's footprint spans more texels than
    // the two bilinear reads, so fine detail would alias: average it.
    let box_filter = sx > 2.0 || sy > 2.0;
    for py in y0..y1 {
        for px in x0..x1 {
            // Sample at the pixel centre, in image space.
            let u = (px as f64 + 0.5 - x) * sx - 0.5;
            let v = (py as f64 + 0.5 - y) * sy - 0.5;
            if u < -0.5 || v < -0.5 || u > iw as f64 - 0.5 || v > ih as f64 - 0.5 {
                continue;
            }
            let [r, g, b, a] = if box_filter {
                box_average(img, (u + 0.5, sx), (v + 0.5, sy))
            } else {
                bilinear(img, u, v)
            };
            if a <= 0.0 {
                continue;
            }
            let i = ((py * cw + px) * 4) as usize;
            over(&mut canvas.px[i..i + 4], r, g, b, a);
        }
    }
}

/// The image at texel-space point (`u`, `v`) (texel centres at
/// integers), bilinear between the four texels around it.
fn bilinear(img: &Image, u: f64, v: f64) -> [f32; 4] {
    let (iw, ih) = (img.px_w as usize, img.px_h as usize);
    let (u0, v0) = (u.floor().max(0.0) as usize, v.floor().max(0.0) as usize);
    let (u1, v1) = ((u0 + 1).min(iw - 1), (v0 + 1).min(ih - 1));
    let (fu, fv) = (
        (u - u.floor()).clamp(0.0, 1.0) as f32,
        (v - v.floor()).clamp(0.0, 1.0) as f32,
    );
    let at = |xx: usize, yy: usize, c: usize| img.rgba[(yy * iw + xx) * 4 + c] as f32;
    core::array::from_fn(|c| {
        let top = at(u0, v0, c) + (at(u1, v0, c) - at(u0, v0, c)) * fu;
        let bot = at(u0, v1, c) + (at(u1, v1, c) - at(u0, v1, c)) * fu;
        top + (bot - top) * fv
    })
}

/// One axis of a box filter: the texels a footprint `scale` texels wide
/// centred at `c` (texel `j` spans `j..j+1`) covers, each weighted by
/// its overlap, clamped to the image's `n` texels; the weights sum to 1.
fn box_taps(c: f64, scale: f64, n: usize) -> impl Iterator<Item = (usize, f32)> {
    let (lo, hi) = (c - 0.5 * scale, c + 0.5 * scale);
    (lo.floor() as i64..hi.ceil() as i64).map(move |j| {
        let overlap = (hi.min(j as f64 + 1.0) - lo.max(j as f64)).max(0.0);
        (j.clamp(0, n as i64 - 1) as usize, (overlap / scale) as f32)
    })
}

/// The average of the texels under a pixel's footprint: `(centre,
/// texels per pixel)` along each axis, a box filter where it minifies
/// and one texel's width where it does not.
fn box_average(img: &Image, (cu, su): (f64, f64), (cv, sv): (f64, f64)) -> [f32; 4] {
    let (iw, ih) = (img.px_w as usize, img.px_h as usize);
    let mut out = [0.0f32; 4];
    for (yy, wy) in box_taps(cv, sv.max(1.0), ih) {
        for (xx, wx) in box_taps(cu, su.max(1.0), iw) {
            let t = &img.rgba[(yy * iw + xx) * 4..(yy * iw + xx) * 4 + 4];
            for (o, &s) in out.iter_mut().zip(t) {
                *o += f32::from(s) * wy * wx;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_ui::scene::{pt, Path, Stroke};

    #[test]
    fn a_solid_square_paints_its_pixels_and_only_them() {
        let mut sc = Scene::new();
        sc.solid(
            Path::rect(pt(1.0, 1.0), 2.0, 2.0),
            Color::rgba(1.0, 0.0, 0.0, 1.0),
        );
        let mut c = Canvas::new(8, 8);
        render(&sc, 2.0, &mut c, &mut NoText);
        let px = |x: usize, y: usize| &c.px[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        assert_eq!(px(3, 3), &[255, 0, 0, 255]);
        assert_eq!(px(1, 1), &[0, 0, 0, 0]);
        assert_eq!(px(6, 6), &[0, 0, 0, 0]);
    }

    #[test]
    fn half_alpha_composites_source_over() {
        let mut sc = Scene::new();
        sc.solid(
            Path::rect(pt(0.0, 0.0), 4.0, 4.0),
            Color::rgba(0.0, 0.0, 1.0, 1.0),
        );
        sc.solid(
            Path::rect(pt(0.0, 0.0), 4.0, 4.0),
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        );
        let mut c = Canvas::new(4, 4);
        render(&sc, 1.0, &mut c, &mut NoText);
        assert_eq!(&c.px[0..4], &[128, 0, 128, 255]);
    }

    #[test]
    fn opaque_destination_fast_path_matches_generic_source_over() {
        for alpha in [1.0 / 255.0, 64.0 / 255.0, 128.0 / 255.0, 254.0 / 255.0, 1.0] {
            let src = premul88(Color::rgba(0.83, 0.21, 0.67, alpha));
            for cov in [1, 16_384, 32_768, 65_280, 65_536] {
                let mut expected = [17, 91, 203, 255];
                let mut actual = expected;
                let (s, k) = scaled(src, cov);
                blend(&mut expected, s, k);
                over_fixed(&mut actual, src, cov);
                assert_eq!(actual, expected, "alpha {alpha}, coverage {cov}");
            }
        }
    }

    #[test]
    fn a_round_stroke_has_round_ends() {
        let mut sc = Scene::new();
        sc.stroke(
            Path::new().move_to(pt(4.0, 8.0)).line_to(pt(12.0, 8.0)),
            Stroke::round(Color::rgba(1.0, 1.0, 1.0, 1.0), 4.0),
        );
        let mut c = Canvas::new(16, 16);
        render(&sc, 1.0, &mut c, &mut NoText);
        let a = |x: usize, y: usize| c.px[(y * 16 + x) * 4 + 3];
        assert_eq!(a(8, 8), 255, "the body");
        assert!(a(2, 8) > 100, "the round cap reaches past the end");
        assert_eq!(a(8, 3), 0, "nothing beyond the width");
    }

    #[test]
    fn an_image_drawn_one_to_one_is_copied() {
        let rgba: Vec<u8> = (0..16).flat_map(|i| [i as u8 * 10, 0, 0, 255]).collect();
        let img = Image {
            px_w: 4,
            px_h: 4,
            rgba: std::sync::Arc::from(rgba.clone()),
        };
        let mut sc = Scene::new();
        sc.ops.push(Op::Image {
            at: pt(0.0, 0.0),
            w: 2.0,
            h: 2.0,
            image: img,
        });
        let mut c = Canvas::new(4, 4);
        render(&sc, 2.0, &mut c, &mut NoText);
        assert_eq!(c.px, rgba);
    }

    #[test]
    fn a_radial_gradient_runs_outward_from_its_centre() {
        let mut sc = Scene::new();
        let stops = vec![
            (0.0, Color::rgba(1.0, 1.0, 1.0, 1.0)),
            (1.0, Color::rgba(0.0, 0.0, 0.0, 1.0)),
        ];
        sc.fill(
            Path::rect(pt(0.0, 0.0), 21.0, 21.0),
            Brush::Radial {
                centre: pt(10.5, 10.5),
                radius: 10.0,
                stops,
            },
        );
        let mut c = Canvas::new(21, 21);
        render(&sc, 1.0, &mut c, &mut NoText);
        let red = |x: usize, y: usize| c.px[(y * 21 + x) * 4];
        assert!(red(10, 10) > 245, "white at the centre");
        assert!(
            red(0, 10) < 15 && red(10, 0) < 15 && red(0, 0) < 15,
            "black at (and past) the radius"
        );
        assert!(
            (red(15, 10) as i32 - 128).abs() < 16,
            "half way at half the radius"
        );
        assert_eq!(red(15, 10), red(10, 15), "the same in every direction");
    }

    #[test]
    fn a_clip_keeps_what_it_holds_inside_its_path() {
        let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
        let mut sc = Scene::new();
        sc.clipped(Path::rect(pt(2.0, 2.0), 4.0, 4.0), |s| {
            s.solid(Path::rect(pt(0.0, 0.0), 8.0, 8.0), white)
        });
        sc.solid(Path::rect(pt(7.0, 7.0), 1.0, 1.0), white);
        let mut c = Canvas::new(8, 8);
        render(&sc, 1.0, &mut c, &mut NoText);
        let a = |x: usize, y: usize| c.px[(y * 8 + x) * 4 + 3];
        assert_eq!((a(3, 3), a(5, 5)), (255, 255), "inside the clip");
        assert_eq!(
            (a(1, 3), a(6, 3), a(3, 1), a(3, 6)),
            (0, 0, 0, 0),
            "outside it"
        );
        assert_eq!(a(7, 7), 255, "after the clip, everywhere again");
    }

    #[test]
    fn a_rect_clip_off_the_grid_covers_exactly_the_part_it_holds() {
        // A 10 × 10 square under a rect clip 2.5..7.25 × 1.75..6.5: the
        // cut outline covers 4.75 × 4.75 px, the edge pixels by their share.
        let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
        let mut sc = Scene::new();
        sc.clipped(Path::rect(pt(2.5, 1.75), 4.75, 4.75), |s| {
            s.solid(Path::rect(pt(0.0, 0.0), 10.0, 10.0), white)
        });
        let mut c = Canvas::new(10, 10);
        render(&sc, 1.0, &mut c, &mut NoText);
        let a = |x: usize, y: usize| c.px[(y * 10 + x) * 4 + 3];
        let area: f64 = (0..100).map(|i| f64::from(c.px[i * 4 + 3]) / 255.0).sum();
        assert!((area - 4.75 * 4.75).abs() < 0.05, "area {area}");
        assert_eq!(
            (a(4, 4), a(2, 4), a(7, 4)),
            (255, 128, 64),
            "inside, half, quarter"
        );
        assert_eq!(
            (a(1, 4), a(8, 4), a(4, 0), a(4, 7)),
            (0, 0, 0, 0),
            "outside"
        );
    }

    #[test]
    fn a_rect_clip_cuts_a_concave_shape_that_leaves_and_comes_back() {
        // A U whose arms rise past the clip's top: the cut runs along the
        // top both ways over the gap between the arms, and cancels.
        let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
        let u = Path::new()
            .move_to(pt(1.0, 0.0))
            .line_to(pt(3.0, 0.0))
            .line_to(pt(3.0, 6.0))
            .line_to(pt(5.0, 6.0))
            .line_to(pt(5.0, 0.0))
            .line_to(pt(7.0, 0.0))
            .line_to(pt(7.0, 8.0))
            .line_to(pt(1.0, 8.0))
            .close();
        let mut sc = Scene::new();
        sc.clipped(Path::rect(pt(0.0, 2.0), 8.0, 6.0), |s| s.solid(u, white));
        let mut c = Canvas::new(8, 8);
        render(&sc, 1.0, &mut c, &mut NoText);
        let a = |x: usize, y: usize| c.px[(y * 8 + x) * 4 + 3];
        assert_eq!(
            (a(1, 3), a(6, 3), a(4, 7)),
            (255, 255, 255),
            "the arms and the base"
        );
        assert_eq!(
            (a(4, 3), a(1, 1), a(0, 5)),
            (0, 0, 0),
            "the gap, above the clip, left of the U"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "safe code: the native run covers it")]
    fn a_rect_clip_on_any_coordinates_stays_on_the_canvas() {
        // Every rect clip with corners on a grid of representative
        // coordinates (NaN, the infinities, off-canvas, between pixels)
        // over a triangle reaching past the canvas: nothing panics and
        // every pixel stays a valid premultiplied one.
        const COORDS: [f64; 7] = [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -2.5,
            0.0,
            1.75,
            9.0,
        ];
        let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
        for &x in &COORDS {
            for &y in &COORDS {
                for &w in &COORDS {
                    for &h in &COORDS {
                        let mut sc = Scene::new();
                        sc.clipped(Path::rect(pt(x, y), w, h), |s| {
                            s.solid(
                                Path::new()
                                    .move_to(pt(-3.0, -1.0))
                                    .line_to(pt(7.0, 2.0))
                                    .line_to(pt(1.0, 6.0))
                                    .close(),
                                white,
                            )
                        });
                        let mut c = Canvas::new(4, 4);
                        render(&sc, 1.0, &mut c, &mut NoText);
                        assert!(c.px.chunks(4).all(|p| p[..3].iter().all(|&v| v <= p[3])));
                    }
                }
            }
        }
    }

    #[test]
    fn clips_nest_and_an_open_clip_ends_with_the_scene() {
        let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
        let mut sc = Scene::new();
        sc.clip(Path::rect(pt(0.0, 0.0), 6.0, 8.0));
        sc.clip(Path::rect(pt(2.0, 0.0), 6.0, 8.0));
        sc.solid(Path::rect(pt(0.0, 0.0), 8.0, 8.0), white);
        let mut c = Canvas::new(8, 8);
        render(&sc, 1.0, &mut c, &mut NoText);
        let row: Vec<u8> = (0..8).map(|x| c.px[(4 * 8 + x) * 4 + 3]).collect();
        assert_eq!(
            row,
            [0, 0, 255, 255, 255, 255, 0, 0],
            "only the intersection"
        );
    }

    #[test]
    fn a_clip_is_anti_aliased_and_clips_images_too() {
        let rgba: Vec<u8> = [255u8, 255, 255, 255].repeat(16);
        let img = Image {
            px_w: 4,
            px_h: 4,
            rgba: std::sync::Arc::from(rgba),
        };
        let mut sc = Scene::new();
        sc.clipped(Path::rect(pt(0.0, 0.0), 1.5, 4.0), |s| {
            s.ops.push(Op::Image {
                at: pt(0.0, 0.0),
                w: 4.0,
                h: 4.0,
                image: img,
            })
        });
        let mut c = Canvas::new(4, 4);
        render(&sc, 1.0, &mut c, &mut NoText);
        let a = |x: usize| c.px[(2 * 4 + x) * 4 + 3];
        assert_eq!((a(0), a(2)), (255, 0));
        assert!((a(1) as i32 - 128).abs() <= 2, "half the edge pixel");
    }

    #[test]
    fn an_image_minified_past_twice_averages_its_texels() {
        // One white texel in three, drawn at a third of its size: every
        // pixel is a third white. (Sampling at pixel centres would land
        // on the same black texel every time.)
        let rgba: Vec<u8> = (0..12)
            .flat_map(|i| if i % 3 == 0 { [255; 4] } else { [0, 0, 0, 255] })
            .collect();
        let img = Image {
            px_w: 12,
            px_h: 1,
            rgba: std::sync::Arc::from(rgba),
        };
        let mut sc = Scene::new();
        sc.ops.push(Op::Image {
            at: pt(0.0, 0.0),
            w: 4.0,
            h: 1.0,
            image: img,
        });
        let mut c = Canvas::new(4, 1);
        render(&sc, 1.0, &mut c, &mut NoText);
        for p in c.px.chunks_exact(4) {
            assert_eq!(p, &[85, 85, 85, 255]);
        }
    }

    #[test]
    fn a_gradient_runs_from_its_first_stop_to_its_last() {
        let mut sc = Scene::new();
        sc.fill(
            Path::rect(pt(0.0, 0.0), 10.0, 1.0),
            Brush::Linear {
                from: pt(0.0, 0.0),
                to: pt(10.0, 0.0),
                stops: vec![
                    (0.0, Color::rgba(0.0, 0.0, 0.0, 1.0)),
                    (1.0, Color::rgba(1.0, 1.0, 1.0, 1.0)),
                ],
            },
        );
        let mut c = Canvas::new(10, 1);
        render(&sc, 1.0, &mut c, &mut NoText);
        assert!(c.px[0] < 20 && c.px[9 * 4] > 235 && (c.px[5 * 4] as i32 - 140).abs() < 15);
    }
}
