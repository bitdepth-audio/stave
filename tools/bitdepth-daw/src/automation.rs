//! Automation in the session: which parameters can be automated, their
//! envelopes (breakpoints in beats, values normalised 0…1, Ableton-style
//! curved segments) and how each parameter maps 0…1 to its own range.
//! The engine plays the same envelopes sample-accurately
//! (`bitdepth_engine::automation`); the window evaluates them with the
//! same curve to show automated controls moving.

use bitdepth_engine::automation::{warp, Point};
use serde::{Deserialize, Serialize};

/// An automatable mixer parameter of a track.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Param {
    Volume,
    Pan,
    /// The send into a return track (by its id).
    Send(u32),
    /// Parameter `index` of the plugin insert `insert` (its uid).
    Plugin {
        insert: u32,
        index: u32,
    },
}

/// One breakpoint: `beat` from the song start, `value` 0…1, and the bend
/// of the segment to the next point (−1…1, 0 = straight).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Bp {
    pub beat: f64,
    pub value: f32,
    #[serde(default)]
    pub curve: f32,
}

/// A parameter's automation: its breakpoints (sorted by beat), whether it
/// is shown as a lane, and whether it plays (a manual change overrides
/// it until automation is re-enabled).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Envelope {
    pub param: Param,
    pub points: Vec<Bp>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// Most breakpoints one envelope holds (the engine's lane capacity).
pub const MAX_POINTS: usize = 4096;

impl Envelope {
    pub fn new(param: Param) -> Self {
        Envelope {
            param,
            points: Vec::new(),
            enabled: true,
        }
    }

    /// Whether it drives its parameter now.
    pub fn plays(&self) -> bool {
        self.enabled && !self.points.is_empty()
    }

    /// The value at `beat`, with the engine's curve.
    pub fn value_at(&self, beat: f64) -> Option<f32> {
        let p = &self.points;
        let first = p.first()?;
        if beat <= first.beat {
            return Some(first.value);
        }
        let i = p.partition_point(|b| b.beat <= beat);
        if i >= p.len() {
            return p.last().map(|b| b.value);
        }
        let (a, b) = (p[i - 1], p[i]);
        let span = b.beat - a.beat;
        if span <= 0.0 {
            return Some(b.value);
        }
        let t = warp((beat - a.beat) / span, a.curve) as f32;
        Some(a.value + (b.value - a.value) * t)
    }

    /// The breakpoints as the engine takes them.
    pub fn engine_points(&self) -> Vec<Point> {
        self.points
            .iter()
            .map(|b| Point::curved(b.beat, b.value.clamp(0.0, 1.0), b.curve.clamp(-1.0, 1.0)))
            .collect()
    }

    /// Drop breakpoints between `from` and `to` (beats) that a straight
    /// line between their neighbours already describes within `tolerance`
    /// (Ramer–Douglas–Peucker), so written automation stays editable.
    pub fn simplify(&mut self, from: f64, to: f64, tolerance: f32) {
        let (a, b) = (
            self.points.partition_point(|p| p.beat < from),
            self.points.partition_point(|p| p.beat <= to),
        );
        if b <= a + 2 {
            return;
        }
        let run = &self.points[a..b];
        let keep = rdp(run.len(), |k| (run[k].beat, run[k].value), tolerance);
        let kept: Vec<Bp> = run
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(p, _)| *p)
            .collect();
        self.points.splice(a..b, kept);
    }

    /// Keep the breakpoints sorted and in range (after an edit).
    pub fn tidy(&mut self) {
        for b in &mut self.points {
            b.beat = b.beat.max(0.0);
            b.value = b.value.clamp(0.0, 1.0);
            b.curve = b.curve.clamp(-1.0, 1.0);
        }
        self.points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        self.points.truncate(MAX_POINTS);
    }
}

/// Ramer–Douglas–Peucker over `len` points (`at(k)` gives point `k`'s
/// position and value, positions ascending): which points to keep so
/// that straight lines between the kept ones pass within `tolerance` of
/// every dropped one. The first and last are always kept. Automation
/// envelopes and recorded per-note expression thin with it.
pub fn rdp(len: usize, at: impl Fn(usize) -> (f64, f32), tolerance: f32) -> Vec<bool> {
    let mut keep = vec![false; len];
    if len == 0 {
        return keep;
    }
    keep[0] = true;
    keep[len - 1] = true;
    let mut stack = vec![(0, len - 1)];
    while let Some((i, j)) = stack.pop() {
        let (p, q) = (at(i), at(j));
        let worst = (i + 1..j)
            .map(|k| {
                let r = at(k);
                let t = if q.0 > p.0 {
                    ((r.0 - p.0) / (q.0 - p.0)) as f32
                } else {
                    0.0
                };
                (k, (r.1 - (p.1 + (q.1 - p.1) * t)).abs())
            })
            .max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((k, _)) = worst.filter(|w| w.1 > tolerance) {
            keep[k] = true;
            stack.push((i, k));
            stack.push((k, j));
        }
    }
    keep
}

/// Volume: the fader law (−60…+6 dB linear, 0 = silence).
pub fn volume_norm(db: f32) -> f32 {
    if db <= -70.0 {
        0.0
    } else {
        ((db + 60.0) / 66.0).clamp(0.0, 1.0)
    }
}
pub fn volume_db(norm: f32) -> f32 {
    if norm <= 0.0 {
        -70.0
    } else {
        -60.0 + norm * 66.0
    }
}
/// Send: knob position, gain = position² (−∞…0 dB).
pub fn send_norm(db: f32) -> f32 {
    if db <= -70.0 {
        0.0
    } else {
        10f32.powf(db / 40.0).min(1.0)
    }
}
pub fn send_db(norm: f32) -> f32 {
    if norm <= 0.0005 {
        -70.0
    } else {
        (40.0 * norm.log10()).max(-70.0)
    }
}
/// Pan −1…1.
pub fn pan_norm(pan: f32) -> f32 {
    ((pan + 1.0) / 2.0).clamp(0.0, 1.0)
}
pub fn pan_value(norm: f32) -> f32 {
    norm * 2.0 - 1.0
}

/// Linear gain for a normalised volume or send value (what the engine
/// applies per sample).
pub fn volume_gain(norm: f32) -> f32 {
    crate::session::gain(volume_db(norm))
}
pub fn send_gain(norm: f32) -> f32 {
    norm * norm
}

impl Param {
    /// "Volume", "Pan", "Send A".
    pub fn label(self, letters: &[(u32, char)]) -> String {
        match self {
            Param::Volume => "Volume".into(),
            Param::Pan => "Pan".into(),
            Param::Send(r) => format!(
                "Send {}",
                letters.iter().find(|l| l.0 == r).map_or('?', |l| l.1)
            ),
            Param::Plugin { index, .. } => format!("Plugin param {}", index + 1),
        }
    }

    /// A normalised value as the parameter shows it: "-6.0 dB", "12L".
    pub fn display(self, norm: f32) -> String {
        let db = |d: f32| {
            if d <= -70.0 {
                "-∞ dB".to_string()
            } else {
                format!("{d:.1} dB")
            }
        };
        match self {
            Param::Volume => db(volume_db(norm)),
            Param::Plugin { .. } => format!("{:.0}%", norm * 100.0),
            Param::Send(_) => db(send_db(norm)),
            Param::Pan => {
                let p = pan_value(norm);
                if p.abs() < 0.01 {
                    "C".into()
                } else {
                    format!(
                        "{}{}",
                        (p.abs() * 50.0).round(),
                        if p < 0.0 { "L" } else { "R" }
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(points: &[(f64, f32)]) -> Envelope {
        Envelope {
            param: Param::Volume,
            points: points
                .iter()
                .map(|&(beat, value)| Bp {
                    beat,
                    value,
                    curve: 0.0,
                })
                .collect(),
            enabled: true,
        }
    }

    #[test]
    fn values_hold_outside_and_interpolate_inside() {
        let e = env(&[(1.0, 0.2), (3.0, 0.6)]);
        assert_eq!(e.value_at(0.0), Some(0.2));
        assert!((e.value_at(2.0).unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(e.value_at(9.0), Some(0.6));
        assert_eq!(env(&[]).value_at(1.0), None);
    }

    #[test]
    fn simplify_keeps_the_shape_and_drops_collinear_points() {
        let pts: Vec<(f64, f32)> = (0..=100)
            .map(|i| (i as f64 * 0.05, if i <= 50 { i as f32 / 50.0 } else { 1.0 }))
            .collect();
        let mut e = env(&pts);
        e.simplify(0.0, 5.0, 0.004);
        assert_eq!(e.points.len(), 3, "ramp up then flat: {:?}", e.points);
        for &(b, v) in &pts {
            assert!((e.value_at(b).unwrap() - v).abs() <= 0.004);
        }
    }

    #[test]
    fn laws_round_trip() {
        // The fader's bottom is silence; everything above it round-trips.
        for db in [-59.0f32, -24.0, -6.0, 0.0, 6.0] {
            assert!((volume_db(volume_norm(db)) - db).abs() < 1e-3);
        }
        for db in [-48.0f32, -12.0, -3.0, 0.0] {
            assert!((send_db(send_norm(db)) - db).abs() < 1e-3);
        }
        assert_eq!(volume_norm(-70.0), 0.0);
        assert_eq!(send_gain(0.0), 0.0);
        assert!((pan_value(pan_norm(-0.4)) + 0.4).abs() < 1e-6);
    }
}
