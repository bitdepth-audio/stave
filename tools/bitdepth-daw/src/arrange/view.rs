//! The arrangement's time axis: which stretch of the song is on screen,
//! where a beat or a second sits across the lanes, and the editing grid.

use crate::session::Transport;

#[derive(Clone, Copy)]
pub struct View {
    /// Lanes' left edge and width, px.
    pub left: f32,
    pub width: f32,
    /// The song time at the left edge, and the seconds across the width.
    pub start: f64,
    pub span: f64,
    pub tempo: f64,
    /// Grid step, beats.
    pub grid: f64,
}

/// The adaptive grid (grid setting 0): the finest note value whose lines
/// stay at least `MIN_PX` apart at this zoom, from one bar down to 1/64.
const MIN_PX: f64 = 12.0;
pub fn adaptive_grid(bar: f64, px_per_beat: f64) -> f64 {
    let steps = [0.0625, 0.125, 0.25, 0.5, 1.0, 2.0];
    steps
        .iter()
        .copied()
        .filter(|g| *g <= bar)
        .find(|g| g * px_per_beat >= MIN_PX)
        .unwrap_or(bar)
}

impl View {
    pub fn new(left: f32, width: f32, start: f64, span: f64, t: &Transport) -> View {
        let bar = f64::from(t.num) * 4.0 / f64::from(t.den);
        let grid = match t.grid {
            0 => adaptive_grid(bar, f64::from(width) / (span * t.tempo / 60.0).max(1e-9)),
            1 => bar,
            g => 4.0 / f64::from(g),
        };
        View {
            left,
            width,
            start,
            span,
            tempo: t.tempo,
            grid,
        }
    }

    pub fn x_of_sec(&self, sec: f64) -> f32 {
        self.left + ((sec - self.start) / self.span) as f32 * self.width
    }

    pub fn x_of_beat(&self, beat: f64) -> f32 {
        self.x_of_sec(beat * 60.0 / self.tempo)
    }

    pub fn sec_of_x(&self, x: f32) -> f64 {
        (self.start + f64::from(x - self.left) / f64::from(self.width) * self.span).max(0.0)
    }

    pub fn beat_of_x(&self, x: f32) -> f64 {
        self.sec_of_x(x) * self.tempo / 60.0
    }

    /// Beats per pixel (for drag distances, which may be negative).
    pub fn beats_per_px(&self) -> f64 {
        self.span / f64::from(self.width) * self.tempo / 60.0
    }

    /// The nearest grid line to `beat`.
    pub fn snap(&self, beat: f64) -> f64 {
        (beat / self.grid).round() * self.grid
    }

    /// The grid cell holding `beat`: [start, end).
    pub fn cell(&self, beat: f64) -> (f64, f64) {
        let start = (beat / self.grid).floor() * self.grid;
        (start, start + self.grid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adaptive_grid_follows_the_zoom() {
        let bar = 4.0;
        assert_eq!(adaptive_grid(bar, 400.0), 0.0625, "zoomed far in: 1/64");
        assert_eq!(adaptive_grid(bar, 50.0), 0.25, "1/16 at 12.5 px");
        assert_eq!(adaptive_grid(bar, 13.0), 1.0, "quarters");
        assert_eq!(adaptive_grid(bar, 1.0), bar, "zoomed out: bars");
        assert_eq!(
            adaptive_grid(3.0, 5.0),
            3.0,
            "a 6/8 bar is the coarsest step"
        );
    }

    #[test]
    fn drag_distances_keep_their_sign() {
        let v = View {
            left: 100.0,
            width: 400.0,
            start: 0.0,
            span: 8.0,
            tempo: 120.0,
            grid: 1.0,
        };
        assert_eq!(f64::from(-50.0f32) * v.beats_per_px(), -2.0);
        assert_eq!(v.beat_of_x(v.left + 50.0), 2.0);
    }
}
