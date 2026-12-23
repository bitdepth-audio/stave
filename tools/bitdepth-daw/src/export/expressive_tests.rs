//! Per-note expression through the real graph and engine: an expressive
//! part exported at engine blocks of 64 and of 1031 frames nulls
//! exactly (the sequencer times every move by the song frame, never by
//! the block), and the expression is really played.

use std::collections::HashMap;

use bitdepth_engine::{EventKind, ProcessContext, Processor};

use super::render::Plan;
use super::tests::{insert, render_main, SR};
use super::Point;
use crate::media::Library;
use crate::note_expr::{set_curve, NoteExprKind};
use crate::processors::Sequenced;
use crate::session::{Clip, Kind, Note, Track};

/// A sine voice per note: pitch from key, tuning and its Pitch
/// expression; level from velocity and its Pressure. Every event acts on
/// its own frame, so the output depends on the song, not the blocks.
#[derive(Default)]
struct Voices {
    /// (id, key, tuning, pitch, level, phase).
    held: Vec<(i32, u8, f32, f32, f32, f64)>,
}

impl Processor for Voices {
    fn prepare(&mut self, _: f64, _: usize) {
        self.held.reserve(64);
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let mut next = 0;
        for i in 0..cx.frames {
            while let Some(e) = cx.events.get(next).filter(|e| e.frame as usize == i) {
                next += 1;
                match e.kind {
                    EventKind::NoteOn {
                        key,
                        velocity,
                        tuning,
                        id,
                        ..
                    } => self.held.push((id, key, tuning, 0.0, velocity, 0.0)),
                    EventKind::NoteOff { id, key, .. } => {
                        self.held.retain(|v| (v.0, v.1) != (id, key))
                    }
                    EventKind::NoteExpr {
                        id, kind, value, ..
                    } => {
                        for v in self.held.iter_mut().filter(|v| v.0 == id) {
                            if kind == NoteExprKind::Pitch.engine() {
                                v.3 = value;
                            } else if kind == NoteExprKind::Pressure.engine() {
                                v.4 = value;
                            }
                        }
                    }
                    EventKind::AllNotesOff => self.held.clear(),
                    _ => {}
                }
            }
            let mut sum = 0.0f32;
            for v in &mut self.held {
                let semis = f64::from(v.1) + f64::from(v.2) + f64::from(v.3) - 69.0;
                v.5 = (v.5 + 440.0 * 2f64.powf(semis / 12.0) / SR).fract();
                sum += v.4 * 0.1 * (std::f64::consts::TAU * v.5).sin() as f32;
            }
            for o in cx.outputs.iter_mut() {
                o[i] = sum;
            }
        }
    }
}

/// A 16-voice expressive part: staggered notes, each bending, swelling
/// and brightening on its own curve (one with a tuning), as a recorded
/// MPE performance would.
fn part(expressive: bool) -> Track {
    let notes: Vec<Note> = (0..16)
        .map(|i| {
            let mut n = Note::new(
                f64::from(i) * 0.125,
                1.5,
                48 + 3 * i as u8,
                0.5 + i as f32 / 40.0,
            );
            if expressive {
                n.tuning = if i == 3 { 0.37 } else { 0.0 };
                let s = i as f32 / 16.0;
                set_curve(
                    &mut n.expression,
                    NoteExprKind::Pitch,
                    vec![
                        [0.0, 0.0],
                        [0.3 + s * 0.2, 2.0 - s],
                        [0.9, -0.5],
                        [1.2, 0.25],
                    ],
                );
                set_curve(
                    &mut n.expression,
                    NoteExprKind::Pressure,
                    vec![[0.0, 0.2], [0.5, 1.0], [1.4, 0.1]],
                );
                set_curve(
                    &mut n.expression,
                    NoteExprKind::Timbre,
                    vec![[0.0, s], [1.0, 1.0 - s]],
                );
            }
            n
        })
        .collect();
    let mut t = Track::new(1, Kind::Midi, "Keys".into());
    t.inserts = vec![insert(60)];
    t.clips.push(Clip {
        id: 1,
        name: String::new(),
        file: String::new(),
        start: 0.25,
        offset: 0.0,
        length: 4.0,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        notes: notes.into(),
        expression: Vec::new(),
        transpose: 0,
        detune: 0,
    });
    t
}

/// The part exported at engine blocks of `block` frames: the left channel.
fn export(t: &Track, block: usize) -> Vec<f32> {
    let (seq, mut w) = Sequenced::new(Box::new(Voices::default()));
    let (notes, expression, moves) = crate::plugins::timed(t, super::tests::TEMPO, SR);
    w.publish(notes, expression, moves);
    let plugins: HashMap<u32, Box<dyn Processor>> =
        HashMap::from([(60, Box::new(seq) as Box<dyn Processor>)]);
    let out = render_main(
        std::slice::from_ref(t),
        &Library::new(),
        plugins,
        vec![Point::Main],
        (
            Plan {
                frames: 120_000,
                tail: 0,
                block,
            },
            block,
        ),
        crate::channel_strip::Master {
            limiter: false,
            ..Default::default()
        },
    );
    out[0][0].clone()
}

#[test]
fn an_expressive_part_nulls_at_engine_blocks_of_64_and_1031() {
    let t = part(true);
    let (small, odd) = (export(&t, 64), export(&t, 1031));
    assert_eq!(small.len(), odd.len());
    let peak = small.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak > 0.1, "it sounds: {peak}");
    let worst = small
        .iter()
        .zip(&odd)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert_eq!(worst, 0.0, "bit-identical at any block size");
    // The expression is played: without it the part differs.
    let plain = export(&part(false), 64);
    let moved = small
        .iter()
        .zip(&plain)
        .filter(|(a, b)| (*a - *b).abs() > 1e-3)
        .count();
    assert!(moved > 10_000, "{moved} frames moved by the expression");
}
