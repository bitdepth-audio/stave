//! The placement math, pure (no AppKit, no Win32): where the clip
//! container and the plugin's view go for a requested rect, a clip rect
//! and the window's height, and the scale a plugin draws at where
//! editors are placed in device pixels. Apps work in points, top-left
//! and y down (egui); AppKit's default (unflipped) views put the origin
//! bottom-left, y up; Win32 and X11 child windows keep the top-left
//! origin and are placed in device pixels.

/// A rectangle in points. Unless a doc says otherwise it is in window
/// coordinates as apps use them: origin at the window content's
/// top-left, y down (egui's convention).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    /// Finite, with a positive area.
    fn is_drawable(self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            && self.w > 0.0
            && self.h > 0.0
    }

    /// The overlap of two rects; `None` when they don't overlap (or
    /// either is empty or not finite, as egui's `Rect::NOTHING` is).
    pub fn intersect(self, other: Rect) -> Option<Rect> {
        if !self.is_drawable() || !other.is_drawable() {
            return None;
        }
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = Rect::new(
            x,
            y,
            self.right().min(other.right()) - x,
            self.bottom().min(other.bottom()) - y,
        );
        r.is_drawable().then_some(r)
    }
}

/// The smallest scale [`fit_centered`] shrinks an editor to.
const MIN_SCALE: f64 = 0.05;

/// An editor of `natural` size centred in `area`, scaled down (never
/// up) to fit when `area` is smaller — the "editor fills a panel" layout.
/// Hand the result to [`Editor::place`](crate::Editor::place): a rect
/// smaller than the natural size scales the plugin's drawing and its
/// mouse coordinates together.
pub fn fit_centered(area: Rect, natural: (f64, f64)) -> Rect {
    let (nw, nh) = natural;
    let scale = (area.w / nw).min(area.h / nh).clamp(MIN_SCALE, 1.0);
    let (w, h) = (nw * scale, nh * scale);
    Rect::new(
        area.x + ((area.w - w) * 0.5).max(0.0),
        area.y + ((area.h - h) * 0.5).max(0.0),
        w,
        h,
    )
}

/// The two AppKit frames one placement sets, both bottom-left origin,
/// y up (only the macOS editor places views).
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frames {
    /// The clip container in the window's root view: the visible part.
    pub clip: Rect,
    /// The plugin's host view inside the clip container, at its full
    /// requested size (so it is offset by whatever is cut away).
    pub view: Rect,
}

/// Where the clip container and the view go to show the view at `at`,
/// cut to `clip` (`None`: uncut), in a window `window_h` points tall.
/// `None` when nothing of it is visible.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn frames(at: Rect, clip: Option<Rect>, window_h: f64) -> Option<Frames> {
    let visible = at.intersect(clip.unwrap_or(at))?;
    Some(Frames {
        clip: Rect::new(visible.x, window_h - visible.bottom(), visible.w, visible.h),
        // Inside the container: x from its left edge; y up from its
        // bottom edge, which is the visible part's bottom (the view's
        // bottom is at or below it, so this is <= 0).
        view: Rect::new(at.x - visible.x, visible.bottom() - at.bottom(), at.w, at.h),
    })
}

/// A rectangle in device pixels, top-left origin, y down.
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The two Win32 child windows one placement sets (only the Windows
/// editor places windows).
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Windows {
    /// The clip container in the parent's client area: the visible part.
    pub clip: PixelRect,
    /// The plugin's host window inside the clip container, at the
    /// plugin's own size (so it is offset by whatever is cut away).
    pub view: PixelRect,
}

/// Where the clip container and the host window go to show an editor
/// `size` device pixels large at `at`, cut to `clip` (`None`: uncut), in
/// a window drawn at `scale` device pixels per point. `None` when
/// nothing of it is visible.
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
pub(crate) fn windows(
    at: Rect,
    clip: Option<Rect>,
    scale: f64,
    size: (i32, i32),
) -> Option<Windows> {
    let visible = at.intersect(clip.unwrap_or(at))?;
    let px = |points: f64| (points * scale).round() as i32;
    let (left, top) = (px(visible.x), px(visible.y));
    let (w, h) = (px(visible.right()) - left, px(visible.bottom()) - top);
    (w > 0 && h > 0).then_some(Windows {
        clip: PixelRect {
            x: left,
            y: top,
            w,
            h,
        },
        view: PixelRect {
            x: px(at.x) - left,
            y: px(at.y) - top,
            w: size.0,
            h: size.1,
        },
    })
}

/// Who decides the device pixels per point an editor draws at, where
/// editors are placed in device pixels (only the Windows editor asks).
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scaling {
    /// The host: the plugin draws at the scale it is told.
    Host,
    /// The plugin: it reads the display's scale itself (or ignores it).
    Plugin,
}

#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
impl Scaling {
    /// From whether the plugin took the scale it was first told.
    pub fn of(took: bool) -> Self {
        if took {
            Scaling::Host
        } else {
            Scaling::Plugin
        }
    }
}

/// The device pixels per point a window draws at: its client area's
/// height in pixels over its height in points. `None` for a window with
/// no height (gone, minimised) or a height that is no number.
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
pub(crate) fn display_scale(client_height: i32, window_height: f64) -> Option<f64> {
    let scale = f64::from(client_height) / window_height;
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

/// What a placement changes about the scale an editor is drawn at.
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rescale {
    /// Nothing: the editor is drawn at the right scale already.
    Keep,
    /// Ask the plugin to draw at this scale. It may refuse, and then
    /// stays at the scale it is drawn at.
    Ask(f64),
    /// The plugin follows the display by itself: it is drawn at this
    /// scale now, which makes its size this many points.
    Follow { drawn: f64, natural: (f64, f64) },
}

/// The scale change that showing an editor `at_w` points wide asks for,
/// in a window drawn at `display` device pixels per point, for a plugin
/// now drawn at `drawn`, `size` device pixels large and `natural_w`
/// points wide at the display's scale.
///
/// - [`Scaling::Host`]: the plugin is told the display's scale times the
///   placement's share of the natural width, when that is a usable
///   scale it is not drawn at already.
/// - [`Scaling::Plugin`]: the plugin is never told; when the display's
///   scale moved (another monitor, a zoom) it has redrawn itself, so its
///   pixels are that many points now.
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
pub(crate) fn rescale(
    scaling: Scaling,
    display: f64,
    at_w: f64,
    natural_w: f64,
    drawn: f64,
    size: (f64, f64),
) -> Rescale {
    match scaling {
        Scaling::Host => {
            let fit = display * at_w / natural_w;
            if fit.is_finite() && fit > 0.0 && fit != drawn {
                Rescale::Ask(fit)
            } else {
                Rescale::Keep
            }
        }
        Scaling::Plugin if display != drawn => Rescale::Follow {
            drawn: display,
            natural: (size.0 / display, size.1 / display),
        },
        Scaling::Plugin => Rescale::Keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_draws_at_its_pixels_over_its_points() {
        assert_eq!(display_scale(1200, 800.0), Some(1.5));
        assert_eq!(display_scale(0, 800.0), None, "minimised, or gone");
        assert_eq!(display_scale(1200, 0.0), None, "no height in points");
        assert_eq!(display_scale(1200, f64::NAN), None);
        assert_eq!(display_scale(1200, -800.0), None);
    }

    #[test]
    fn a_plugin_that_takes_a_scale_is_told_the_placements_share_of_its_natural_size() {
        let host = |at_w, natural_w, drawn| {
            rescale(Scaling::Host, 1.5, at_w, natural_w, drawn, (600.0, 450.0))
        };
        assert_eq!(
            host(400.0, 400.0, 1.5),
            Rescale::Keep,
            "at its natural size"
        );
        assert_eq!(
            host(200.0, 400.0, 1.5),
            Rescale::Ask(0.75),
            "placed at half its width, drawn at half the display's scale"
        );
        assert_eq!(host(200.0, 400.0, 0.75), Rescale::Keep, "already there");
        assert_eq!(host(400.0, 400.0, 0.75), Rescale::Ask(1.5), "and back");
        assert_eq!(host(0.0, 400.0, 1.5), Rescale::Keep, "no width: no scale");
        assert_eq!(host(400.0, 0.0, 1.5), Rescale::Keep, "no natural size");
        assert_eq!(host(f64::NAN, 400.0, 1.5), Rescale::Keep);
    }

    #[test]
    fn a_plugin_that_keeps_its_own_scale_is_followed_when_the_display_changes() {
        let plugin = |display, at_w, drawn| {
            rescale(Scaling::Plugin, display, at_w, 400.0, drawn, (800.0, 600.0))
        };
        assert_eq!(plugin(1.0, 400.0, 1.0), Rescale::Keep);
        assert_eq!(
            plugin(1.0, 200.0, 1.0),
            Rescale::Keep,
            "a smaller placement cuts it; it is never told a scale"
        );
        assert_eq!(
            plugin(2.0, 400.0, 1.0),
            Rescale::Follow {
                drawn: 2.0,
                natural: (400.0, 300.0)
            },
            "moved to a display at twice the scale: its 800 × 600 pixels are 400 × 300 points"
        );
        assert_eq!(Scaling::of(true), Scaling::Host);
        assert_eq!(Scaling::of(false), Scaling::Plugin);
    }

    #[test]
    fn windows_are_placed_in_device_pixels_from_the_top_left() {
        let w = windows(Rect::new(10.0, 20.0, 400.0, 300.0), None, 1.5, (600, 450)).unwrap();
        assert_eq!(
            w.clip,
            PixelRect {
                x: 15,
                y: 30,
                w: 600,
                h: 450
            }
        );
        assert_eq!(
            w.view,
            PixelRect {
                x: 0,
                y: 0,
                w: 600,
                h: 450
            }
        );
    }

    #[test]
    fn a_window_cut_on_the_left_and_top_shifts_inside_its_container() {
        // A dock from (100, 150); the view starts 150 points left of it
        // and 50 above.
        let dock = Rect::new(100.0, 150.0, 800.0, 500.0);
        let w = windows(
            Rect::new(-50.0, 100.0, 400.0, 300.0),
            Some(dock),
            2.0,
            (800, 600),
        )
        .unwrap();
        assert_eq!(
            w.clip,
            PixelRect {
                x: 200,
                y: 300,
                w: 500,
                h: 500
            }
        );
        assert_eq!(
            w.view,
            PixelRect {
                x: -300,
                y: -100,
                w: 800,
                h: 600
            }
        );
    }

    #[test]
    fn a_window_larger_than_its_placement_is_cut_to_the_placement() {
        // A plugin that keeps its own scale: 400 × 300 pixels shown in a
        // 200 × 150 point placement at 1 px/pt.
        let w = windows(Rect::new(0.0, 0.0, 200.0, 150.0), None, 1.0, (400, 300)).unwrap();
        assert_eq!((w.clip.w, w.clip.h), (200, 150));
        assert_eq!((w.view.w, w.view.h), (400, 300));
    }

    #[test]
    fn a_window_outside_the_clip_or_under_a_pixel_is_not_placed() {
        let dock = Rect::new(0.0, 0.0, 300.0, 300.0);
        let out = Rect::new(400.0, 0.0, 100.0, 100.0);
        assert_eq!(windows(out, Some(dock), 1.0, (100, 100)), None);
        let sliver = Rect::new(0.0, 0.0, 0.2, 100.0);
        assert_eq!(windows(sliver, None, 1.0, (100, 100)), None);
    }

    #[test]
    fn intersect_is_the_overlap_or_nothing() {
        let a = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(
            a.intersect(Rect::new(60.0, 10.0, 100.0, 100.0)),
            Some(Rect::new(60.0, 10.0, 40.0, 40.0))
        );
        assert_eq!(
            a.intersect(Rect::new(100.0, 0.0, 10.0, 10.0)),
            None,
            "touching edges"
        );
        assert_eq!(a.intersect(Rect::new(0.0, 0.0, 0.0, 10.0)), None, "empty");
        let nothing = Rect::new(
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        assert_eq!(a.intersect(nothing), None, "egui's Rect::NOTHING");
    }

    #[test]
    fn fit_centers_at_natural_size_when_there_is_room() {
        let r = fit_centered(Rect::new(10.0, 20.0, 600.0, 400.0), (400.0, 300.0));
        assert_eq!(r, Rect::new(110.0, 70.0, 400.0, 300.0));
    }

    #[test]
    fn fit_scales_down_by_the_tighter_axis() {
        let r = fit_centered(Rect::new(0.0, 0.0, 200.0, 300.0), (400.0, 300.0));
        assert_eq!(r, Rect::new(0.0, 75.0, 200.0, 150.0));
        let tiny = fit_centered(Rect::new(0.0, 0.0, 1.0, 1.0), (400.0, 300.0));
        assert_eq!((tiny.w, tiny.h), (20.0, 15.0), "floored at MIN_SCALE");
    }

    #[test]
    fn uncut_view_fills_its_container_flipped_to_y_up() {
        let f = frames(Rect::new(10.0, 20.0, 400.0, 300.0), None, 1000.0).unwrap();
        assert_eq!(f.clip, Rect::new(10.0, 680.0, 400.0, 300.0));
        assert_eq!(f.view, Rect::new(0.0, 0.0, 400.0, 300.0));
    }

    #[test]
    fn view_cut_on_the_left_shifts_left_inside_its_container() {
        // A dock from x = 100; the view starts 150 points left of it.
        let dock = Rect::new(100.0, 0.0, 800.0, 500.0);
        let f = frames(Rect::new(-50.0, 100.0, 400.0, 300.0), Some(dock), 600.0).unwrap();
        assert_eq!(f.clip, Rect::new(100.0, 200.0, 250.0, 300.0));
        assert_eq!(f.view, Rect::new(-150.0, 0.0, 400.0, 300.0));
    }

    #[test]
    fn view_cut_at_the_bottom_sinks_below_its_container() {
        // AppKit's y is up: cutting 100 points off the bottom moves the
        // view 100 points down inside the container.
        let dock = Rect::new(0.0, 0.0, 800.0, 300.0);
        let f = frames(Rect::new(0.0, 100.0, 400.0, 300.0), Some(dock), 600.0).unwrap();
        assert_eq!(f.clip, Rect::new(0.0, 300.0, 400.0, 200.0));
        assert_eq!(f.view, Rect::new(0.0, -100.0, 400.0, 300.0));
    }

    #[test]
    fn view_cut_on_top_and_right_keeps_its_origin() {
        let dock = Rect::new(0.0, 50.0, 300.0, 1000.0);
        let f = frames(Rect::new(0.0, 0.0, 400.0, 300.0), Some(dock), 600.0).unwrap();
        assert_eq!(f.clip, Rect::new(0.0, 300.0, 300.0, 250.0));
        assert_eq!(f.view, Rect::new(0.0, 0.0, 400.0, 300.0));
    }

    #[test]
    fn view_outside_the_clip_is_not_placed() {
        let dock = Rect::new(0.0, 0.0, 300.0, 300.0);
        assert_eq!(
            frames(Rect::new(400.0, 0.0, 100.0, 100.0), Some(dock), 600.0),
            None
        );
    }
}
