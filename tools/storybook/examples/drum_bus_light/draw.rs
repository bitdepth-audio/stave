use super::*;
pub(super) fn c(v: u32) -> Color {
    Color::rgba(
        ((v >> 16) & 255) as f64 / 255.,
        ((v >> 8) & 255) as f64 / 255.,
        (v & 255) as f64 / 255.,
        1.,
    )
}
pub(super) fn rr(x: f64, y: f64, w: f64, h: f64, r: f64) -> Path {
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
pub(super) fn rect(s: &mut Scene, x: f64, y: f64, w: f64, h: f64, r: f64, col: u32) {
    s.solid(rr(x, y, w, h, r), c(col));
}
pub(super) fn text(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, col: u32, weight: u16) {
    s.text_in(
        pt(x, y),
        t,
        size,
        c(col),
        Font::new(Family::Sans, weight).align(TextAlign::Left),
    );
}
pub(super) fn center(s: &mut Scene, x: f64, y: f64, t: &str, size: f64, col: u32) {
    s.text_in(pt(x, y), t, size, c(col), Font::new(Family::Sans, 450));
}
pub(super) fn line(s: &mut Scene, x: f64, y: f64, x2: f64, y2: f64, col: u32, w: f64) {
    s.stroke(
        Path::polyline(&[pt(x, y), pt(x2, y2)]),
        Stroke::round(c(col), w),
    );
}
