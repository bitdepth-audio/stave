//! Per-note expression in a MIDI clip: each note's own pitch, timbre and
//! pressure curves (what an MPE controller, a MIDI 2.0 keyboard or a
//! CLAP/VST3 note expression moves), stored on the note in beats from
//! its start, thinned when recorded, and turned into frame-timed engine
//! events when the track's part is built.
//!
//! A curve is breakpoints joined by straight lines, held before the
//! first and after the last. The file names each curve by its kind
//! (`{"kind": "pitch", "points": [[beat, value], …]}`), so kinds added
//! later (stave-core has CLAP's seven) need no format change.

use serde::{Deserialize, Serialize};
use stave_dsp::NoteExpressionKind;

/// What a [`NoteCurve`] moves.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "snake_case")]
pub enum NoteExprKind {
    /// Semitones from the note's own pitch (its key and tuning).
    Pitch,
    /// 0..=1: MPE's Y axis (CC74), CLAP's and VST3's brightness.
    Timbre,
    /// 0..=1: per-note pressure (MPE's channel pressure, poly aftertouch).
    Pressure,
}

impl NoteExprKind {
    pub const ALL: [Self; 3] = [Self::Pitch, Self::Timbre, Self::Pressure];

    /// stave-core's kind, which plugins are sent.
    pub const fn stave(self) -> NoteExpressionKind {
        match self {
            Self::Pitch => NoteExpressionKind::Pitch,
            Self::Timbre => NoteExpressionKind::Timbre,
            Self::Pressure => NoteExpressionKind::Pressure,
        }
    }

    /// The engine event's kind (stave-core's index; see
    /// `bitdepth_engine::event::note_expr`).
    pub const fn engine(self) -> u8 {
        self.stave().index() as u8
    }

    /// The kind as the API and the file name it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pitch => "pitch",
            Self::Timbre => "timbre",
            Self::Pressure => "pressure",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    /// The value with no curve: no bend, no timbre, no pressure.
    pub const fn rest(self) -> f32 {
        self.stave().rest()
    }

    /// `value` held to the kind's range (pitch is unbounded; NaN is rest).
    pub fn clamp(self, value: f32) -> f32 {
        self.stave().clamp(value)
    }

    /// How far a thinned curve may stray from what was played: a
    /// hundredth of a semitone, or 1/1024 of timbre's and pressure's range.
    pub const fn tolerance(self) -> f32 {
        match self {
            Self::Pitch => 0.01,
            Self::Timbre | Self::Pressure => 1.0 / 1024.0,
        }
    }
}

/// One kind of a note's expression over time.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct NoteCurve {
    pub kind: NoteExprKind,
    /// `[beat, value]`: beats from the note's start (≥ 0, ascending) and
    /// the value there, in the kind's units. A curve may run past the
    /// note's length; it plays until the note-off.
    pub points: Vec<[f32; 2]>,
}

/// Most breakpoints one curve keeps (a recorded curve is thinned well
/// below it; the cap bounds what an edit or the API can store).
pub const MAX_POINTS: usize = 4096;

impl NoteCurve {
    /// The value at `beat` from the note's start: linear between
    /// breakpoints, held outside them, the kind's rest with none.
    pub fn value_at(&self, beat: f32) -> f32 {
        let p = &self.points;
        let Some(first) = p.first() else {
            return self.kind.rest();
        };
        let i = p.partition_point(|q| q[0] <= beat);
        if i == 0 {
            return first[1];
        }
        let a = p[i - 1];
        let Some(b) = p.get(i) else {
            return a[1];
        };
        let t = (beat - a[0]) / (b[0] - a[0]);
        a[1] + (b[1] - a[1]) * t
    }

    /// Breakpoints sorted (stably) with finite beats ≥ 0 and values in
    /// range, at most [`MAX_POINTS`].
    pub fn tidy(&mut self) {
        let kind = self.kind;
        self.points.retain(|p| p[0].is_finite());
        for p in &mut self.points {
            p[0] = p[0].max(0.0);
            p[1] = kind.clamp(p[1]);
        }
        self.points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        self.points.truncate(MAX_POINTS);
    }

    /// Drop breakpoints the kind's [`tolerance`](NoteExprKind::tolerance)
    /// lets a straight line stand for (as automation thins).
    pub fn thin(&mut self) {
        let p = &self.points;
        let keep = crate::automation::rdp(
            p.len(),
            |k| (f64::from(p[k][0]), p[k][1]),
            self.kind.tolerance(),
        );
        let mut k = keep.iter();
        self.points.retain(|_| *k.next().unwrap_or(&true));
    }
}

/// A note's curve of `kind`.
pub fn curve(expression: &[NoteCurve], kind: NoteExprKind) -> Option<&NoteCurve> {
    expression.iter().find(|c| c.kind == kind)
}

/// Replace a note's curve of `kind` with `points` (tidied; none removes
/// it). Curves stay in [`NoteExprKind::ALL`]'s order, so equal
/// expression serialises identically.
pub fn set_curve(expression: &mut Vec<NoteCurve>, kind: NoteExprKind, points: Vec<[f32; 2]>) {
    expression.retain(|c| c.kind != kind);
    if points.is_empty() {
        return;
    }
    let mut c = NoteCurve { kind, points };
    c.tidy();
    expression.push(c);
    expression.sort_by_key(|c| NoteExprKind::ALL.iter().position(|k| *k == c.kind));
}

/// One per-note expression move in song frames, as the sequencer plays it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedNoteExpr {
    pub at: u64,
    /// Its note's start: a move is played only for a note that started
    /// in this run of playback (a locate does not restart notes).
    pub on: u64,
    pub id: i32,
    pub key: u8,
    /// The engine's kind (see [`NoteExprKind::engine`]).
    pub kind: u8,
    pub value: f32,
}

/// The moves that play `curve` on note `id` (`key`) sounding over song
/// frames `[on, off)`, appended to `out` in time order: its value at the
/// note's start, at `on`; each breakpoint; and along a ramp one move
/// every `step` frames on a grid from `on` (1 ms keeps a glide smooth;
/// the plugin smooths between). A value equal to the last one sent is
/// not sent again, and nothing is sent from the note-off on.
pub fn timed(
    curve: &NoteCurve,
    note: (u64, u64, i32, u8),
    frames_per_beat: f64,
    step: u64,
    out: &mut Vec<TimedNoteExpr>,
) {
    let (on, off, id, key) = note;
    let step = step.max(1);
    let kind = curve.kind.engine();
    let frame = |beat: f32| on + (f64::from(beat) * frames_per_beat).round().max(0.0) as u64;
    let beat_of = |at: u64| ((at - on) as f64 / frames_per_beat) as f32;
    let start = out.len();
    let send = |out: &mut Vec<TimedNoteExpr>, at: u64, value: f32| {
        if at >= off {
            return;
        }
        if let Some(last) = out[start..].last_mut() {
            if last.value == value {
                return;
            }
            if last.at == at {
                last.value = value;
                return;
            }
        }
        out.push(TimedNoteExpr {
            at,
            on,
            id,
            key,
            kind,
            value,
        });
    };
    send(out, on, curve.value_at(0.0));
    for w in curve.points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (fa, fb) = (frame(a[0]), frame(b[0]));
        if fb <= on {
            continue;
        }
        if a[1] != b[1] && fb > fa {
            // Grid frames strictly inside (fa, fb).
            let mut at = on + ((fa.max(on) - on) / step + 1) * step;
            while at < fb && at < off {
                let t = (beat_of(at) - a[0]) / (b[0] - a[0]);
                send(out, at, a[1] + (b[1] - a[1]) * t);
                at += step;
            }
        }
        send(out, fb, b[1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pitch(points: &[[f32; 2]]) -> NoteCurve {
        NoteCurve {
            kind: NoteExprKind::Pitch,
            points: points.to_vec(),
        }
    }

    #[test]
    fn kinds_are_stave_cores_and_the_engines() {
        use bitdepth_engine::event::note_expr;
        assert_eq!(NoteExprKind::Pitch.engine(), note_expr::PITCH);
        assert_eq!(NoteExprKind::Timbre.engine(), note_expr::TIMBRE);
        assert_eq!(NoteExprKind::Pressure.engine(), note_expr::PRESSURE);
        for k in NoteExprKind::ALL {
            assert_eq!(NoteExprKind::parse(k.name()), Some(k));
        }
    }

    #[test]
    fn a_curve_is_linear_between_points_and_held_outside() {
        let c = pitch(&[[0.5, 0.0], [1.5, 2.0]]);
        assert_eq!(c.value_at(0.0), 0.0);
        assert_eq!(c.value_at(1.0), 1.0);
        assert_eq!(c.value_at(9.0), 2.0);
        assert_eq!(pitch(&[]).value_at(1.0), 0.0, "rest");
        let jump = pitch(&[[1.0, 0.0], [1.0, 5.0]]);
        assert_eq!(jump.value_at(1.0), 5.0, "a step takes the later value");
    }

    #[test]
    fn set_curve_tidies_orders_by_kind_and_empty_removes() {
        let mut e = Vec::new();
        set_curve(
            &mut e,
            NoteExprKind::Pressure,
            vec![[0.5, 2.0], [-1.0, 0.5]],
        );
        set_curve(&mut e, NoteExprKind::Pitch, vec![[0.0, 1.0]]);
        assert_eq!(
            e.iter().map(|c| c.kind).collect::<Vec<_>>(),
            [NoteExprKind::Pitch, NoteExprKind::Pressure]
        );
        assert_eq!(e[1].points, [[0.0, 0.5], [0.5, 1.0]], "clamped and sorted");
        set_curve(&mut e, NoteExprKind::Pitch, vec![]);
        assert_eq!(e.len(), 1);
    }

    /// SplitMix64: the repo's seeded generator for sweeps.
    fn rng(seed: &mut u64) -> f32 {
        *seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }

    #[test]
    fn thinning_keeps_every_played_value_within_tolerance() {
        // 200 random "recorded" curves of each kind, one point per 1/192
        // beat (as a controller at ~200 Hz), random walks with jumps.
        let mut seed = 7;
        for kind in NoteExprKind::ALL {
            for _ in 0..200 {
                let n = 2 + (rng(&mut seed) * 400.0) as usize;
                let mut v = kind.rest();
                let raw: Vec<[f32; 2]> = (0..n)
                    .map(|i| {
                        let r = rng(&mut seed);
                        v += if r > 0.97 { 0.3 } else { (r - 0.5) * 0.02 };
                        [i as f32 / 192.0, kind.clamp(v)]
                    })
                    .collect();
                let mut c = NoteCurve {
                    kind,
                    points: raw.clone(),
                };
                c.thin();
                assert!(c.points.len() <= raw.len());
                assert_eq!(c.points.first(), raw.first());
                assert_eq!(c.points.last(), raw.last());
                for p in &raw {
                    let err = (c.value_at(p[0]) - p[1]).abs();
                    assert!(err <= kind.tolerance() * 1.0001, "{kind:?} {err}");
                }
            }
        }
    }

    #[test]
    fn a_ramp_plays_its_start_breakpoints_and_one_move_a_millisecond() {
        // 48 kHz, 120 BPM: 24 000 frames a beat, 48 a millisecond.
        let c = pitch(&[[0.0, 0.0], [0.01, 2.0], [0.5, 2.0], [0.5, -1.0]]);
        let mut out = Vec::new();
        timed(&c, (1000, 1000 + 24_000, 9, 60), 24_000.0, 48, &mut out);
        assert_eq!(out[0].at, 1000, "the start value at the note-on");
        assert_eq!(out[0].value, 0.0);
        // 0.01 beat = 240 frames: grid moves at 48, 96, 144, 192, then the point.
        let ramp: Vec<(u64, f32)> = out[1..6].iter().map(|x| (x.at - 1000, x.value)).collect();
        for (got, want) in
            ramp.iter()
                .zip([(48, 0.4), (96, 0.8), (144, 1.2), (192, 1.6), (240, 2.0)])
        {
            assert_eq!(got.0, want.0);
            assert!((got.1 - want.1).abs() < 1e-6, "{ramp:?}");
        }
        // The flat stretch sends nothing; the step at 0.5 beat sends -1.
        assert_eq!(out.len(), 7);
        assert_eq!((out[6].at - 1000, out[6].value), (12_000, -1.0));
        assert!(out.iter().all(|x| x.id == 9 && x.key == 60 && x.on == 1000));
    }

    #[test]
    fn nothing_plays_from_the_note_off_on() {
        let c = pitch(&[[0.0, 0.0], [2.0, 4.0]]);
        let mut out = Vec::new();
        timed(&c, (0, 480, 1, 60), 24_000.0, 48, &mut out);
        assert!(out.iter().all(|x| x.at < 480));
        assert_eq!(out.last().unwrap().at, 432);
    }
}
