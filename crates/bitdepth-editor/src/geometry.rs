//! The placement math, pure (no AppKit): where the clip container and
//! the plugin's view go for a requested rect, a clip rect and the
//! window's height. Apps work top-left and y down (egui); AppKit's
//! default (unflipped) views put the origin bottom-left, y up.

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

#[cfg(test)]
mod tests {
    use super::*;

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
