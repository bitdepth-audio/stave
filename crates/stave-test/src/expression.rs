//! What an instrument owes the player's controllers, checked through
//! its real VST3 and CLAP wrappers ([`linked`](crate::linked)): the
//! sustain pedal holds released notes with the standard semantics,
//! pitch bend moves the pitch ±2 semitones, and the mod wheel and
//! aftertouch change the sound. [`expression_tests!`](crate::expression_tests)
//! mounts one test each:
//!
//! ```ignore
//! stave_test::expression_tests!(stave_chime_vst3);
//! ```

use stave_core::expression::DEFAULT_BEND_SEMITONES;
use stave_core::{Event, NoteEvent};
use stave_host::realtime::{Expression, ExpressionKind};
use stave_measure::level::rms;
use stave_measure::spectrum::goertzel;

use crate::linked::{Linked, RATE};

/// The key every check plays (A4).
const KEY: i16 = 69;
/// The run each check makes, seconds.
const SECONDS: f64 = 0.6;

fn frames(seconds: f64) -> usize {
    (seconds * RATE) as usize
}

fn on(at: f64) -> Event {
    Event::note(frames(at), NoteEvent::on(KEY, 0.8))
}

fn off(at: f64) -> Event {
    Event::note(frames(at), NoteEvent::off(KEY, 0.0))
}

fn x(at: f64, kind: ExpressionKind) -> Expression {
    Expression::new(frames(at) as u32, 0, kind)
}

fn pedal(at: f64, down: bool) -> Expression {
    x(
        at,
        ExpressionKind::Cc {
            cc: 64,
            value: if down { 1.0 } else { 0.0 },
        },
    )
}

/// Each format's channel 0 for one run on a fresh instance of each.
fn run(
    open: &dyn Fn() -> Vec<Linked>,
    notes: &[Event],
    expression: &[Expression],
) -> Vec<(&'static str, Vec<f32>)> {
    open()
        .into_iter()
        .map(|mut f| {
            let out = f.run(frames(SECONDS), notes, expression);
            (f.format, out.into_iter().next().expect("an output channel"))
        })
        .collect()
}

/// The largest difference between two runs, relative to the first's
/// peak.
fn difference(a: &[f32], b: &[f32]) -> f64 {
    let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9);
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max) as f64
        / f64::from(peak)
}

/// A note released under the pedal sounds exactly as a note still held;
/// lifting the pedal releases it exactly as a note off then would; and
/// without the pedal the release is heard (the check is not vacuous).
pub fn sustain_holds(open: &dyn Fn() -> Vec<Linked>) {
    let held = run(open, &[on(0.0)], &[]);
    let pedalled = run(open, &[on(0.0), off(0.1)], &[pedal(0.0, true)]);
    let released = run(open, &[on(0.0), off(0.1)], &[]);
    let lifted = run(
        open,
        &[on(0.0), off(0.1)],
        &[pedal(0.0, true), pedal(0.3, false)],
    );
    let off_at_lift = run(open, &[on(0.0), off(0.3)], &[]);
    for i in 0..held.len() {
        let format = held[i].0;
        assert!(rms(&held[i].1) > 1e-4, "{format}: the held note sounds");
        let d = difference(&held[i].1, &pedalled[i].1);
        assert!(
            d < 1e-5,
            "{format}: a note released under the pedal must sound as one held (differs by {d:.2e})"
        );
        let d = difference(&held[i].1, &released[i].1);
        assert!(
            d > 1e-3,
            "{format}: without the pedal the release must be heard (differs by {d:.2e})"
        );
        let d = difference(&off_at_lift[i].1, &lifted[i].1);
        assert!(d < 1e-5, "{format}: lifting the pedal must release the note as a note off then (differs by {d:.2e})");
    }
}

/// The strongest component of `buf` between 60 Hz and 2 kHz, Hz.
fn strongest(buf: &[f32]) -> f64 {
    (60..2_000)
        .step_by(2)
        .map(f64::from)
        .max_by(|a, b| goertzel(buf, a / RATE).total_cmp(&goertzel(buf, b / RATE)))
        .expect("a range")
}

/// Full bend up moves the spectrum up 2 semitones: the held note's
/// strongest component moves to its bent pitch.
pub fn bend_shifts_pitch(open: &dyn Fn() -> Vec<Linked>) {
    let ratio = (DEFAULT_BEND_SEMITONES / 12.0).exp2();
    let window = frames(0.25)..frames(SECONDS);
    let plain = run(open, &[on(0.0)], &[]);
    let bent = run(open, &[on(0.0)], &[x(0.0, ExpressionKind::PitchBend(1.0))]);
    for i in 0..plain.len() {
        let format = plain[i].0;
        let (a, b) = (&plain[i].1[window.clone()], &bent[i].1[window.clone()]);
        let f = strongest(a);
        let at = |buf: &[f32], hz: f64| goertzel(buf, hz / RATE);
        assert!(
            at(a, f) > 4.0 * at(a, f * ratio),
            "{format}: unbent, the note sits at {f} Hz"
        );
        assert!(
            at(b, f * ratio) > 4.0 * at(b, f),
            "{format}: bent up, {f} Hz must move to {:.1} Hz ({:.3e} there, {:.3e} left at {f})",
            f * ratio,
            at(b, f * ratio),
            at(b, f)
        );
    }
}

/// A controller at full changes the held note's sound (by at least
/// −26 dB of it).
fn controller_moves(open: &dyn Fn() -> Vec<Linked>, kind: ExpressionKind, what: &str) {
    let window = frames(0.1)..frames(SECONDS);
    let plain = run(open, &[on(0.0)], &[]);
    let moved = run(open, &[on(0.0)], &[x(0.0, kind)]);
    for i in 0..plain.len() {
        let format = plain[i].0;
        let (a, b) = (&plain[i].1[window.clone()], &moved[i].1[window.clone()]);
        let change: Vec<f32> = a.iter().zip(b).map(|(x, y)| x - y).collect();
        let ratio = rms(&change) / rms(a).max(1e-12);
        assert!(
            ratio > 0.05,
            "{format}: {what} at full must change the sound (changed {ratio:.4} of it)"
        );
    }
}

pub fn mod_wheel_moves(open: &dyn Fn() -> Vec<Linked>) {
    controller_moves(
        open,
        ExpressionKind::Cc { cc: 1, value: 1.0 },
        "the mod wheel",
    );
}

pub fn aftertouch_moves(open: &dyn Fn() -> Vec<Linked>) {
    controller_moves(open, ExpressionKind::Pressure(1.0), "aftertouch");
}

/// The expression checks for the instrument crate `$krate`, one test
/// each, through its VST3 and CLAP wrappers.
#[macro_export]
macro_rules! expression_tests {
    ($krate:path) => {
        #[test]
        fn the_sustain_pedal_holds_released_notes() {
            $crate::expression::sustain_holds(&|| $crate::linked_formats!($krate));
        }

        #[test]
        fn pitch_bend_moves_the_pitch_two_semitones() {
            $crate::expression::bend_shifts_pitch(&|| $crate::linked_formats!($krate));
        }

        #[test]
        fn the_mod_wheel_changes_the_sound() {
            $crate::expression::mod_wheel_moves(&|| $crate::linked_formats!($krate));
        }

        #[test]
        fn aftertouch_changes_the_sound() {
            $crate::expression::aftertouch_moves(&|| $crate::linked_formats!($krate));
        }
    };
}
