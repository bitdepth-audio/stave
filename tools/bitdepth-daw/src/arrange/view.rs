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

impl View {
    pub fn new(left: f32, width: f32, start: f64, span: f64, t: &Transport) -> View {
        let bar = f64::from(t.num) * 4.0 / f64::from(t.den);
        let grid = if t.grid == 1 { bar } else { 4.0 / f64::from(t.grid) };
        View { left, width, start, span, tempo: t.tempo, grid }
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
    fn drag_distances_keep_their_sign() {
        let v = View { left: 100.0, width: 400.0, start: 0.0, span: 8.0, tempo: 120.0, grid: 1.0 };
        assert_eq!(f64::from(-50.0f32) * v.beats_per_px(), -2.0);
        assert_eq!(v.beat_of_x(v.left + 50.0), 2.0);
    }
}
