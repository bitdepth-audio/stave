//! An instrument's view of the channel controllers: where the pitch
//! bend, mod wheel and pressure sit, and the sustain pedal holding
//! released notes. Every Bitdepth instrument plays the same rules, so
//! they live here once.
//!
//! ```text
//! EventKind::Note(On)        → expression.note_on(key);  start the voice
//! EventKind::Note(Off)       → if expression.note_off(key) { release it }
//! EventKind::Expression(x)   → expression.apply(&x, |key| release it)
//! ```
//!
//! Channels are not told apart: every channel's controllers move the one
//! state. Per-note expression (MPE, MIDI 2.0, CLAP and VST3 note
//! expression) is [`note_expression`](crate::note_expression)'s, and
//! adds to this: a note's pitch bend sums with the channel's, as MPE's
//! master and member channels do.

use crate::event::{ExpressionEvent, ExpressionKind};

/// The sustain pedal's control change.
pub const SUSTAIN_CC: u8 = 64;
/// The mod wheel's control change.
pub const MOD_WHEEL_CC: u8 = 1;
/// The bend range when an instrument names none: ±2 semitones, the
/// General MIDI default.
pub const DEFAULT_BEND_SEMITONES: f64 = 2.0;

/// The sustain pedal (CC 64), with the standard semantics: while it is
/// down a released key keeps sounding; lifting it releases every key
/// it held that is not still pressed. Pressing a held key again is a
/// new note (the instrument retriggers it) that the pedal holds afresh
/// once released. Allocation-free: two 128-key sets.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Sustain {
    down: bool,
    /// Keys physically down.
    pressed: u128,
    /// Keys released while the pedal was down, still sounding.
    held: u128,
}

fn bit(key: i16) -> Option<u128> {
    (0..128).contains(&key).then(|| 1u128 << key)
}

impl Sustain {
    pub const fn new() -> Self {
        Self {
            down: false,
            pressed: 0,
            held: 0,
        }
    }

    pub fn is_down(&self) -> bool {
        self.down
    }

    /// Whether the pedal is holding `key` (released, still sounding).
    pub fn holds(&self, key: i16) -> bool {
        bit(key).is_some_and(|b| self.held & b != 0)
    }

    /// `key` pressed.
    pub fn note_on(&mut self, key: i16) {
        if let Some(b) = bit(key) {
            self.pressed |= b;
            self.held &= !b;
        }
    }

    /// `key` released: true when the instrument should release it now,
    /// false when the pedal holds it.
    pub fn note_off(&mut self, key: i16) -> bool {
        let Some(b) = bit(key) else { return true };
        self.pressed &= !b;
        if self.down {
            self.held |= b;
            false
        } else {
            true
        }
    }

    /// The pedal moved: `release` is called for each key it let go of
    /// (lifted: every held key not still pressed), lowest first.
    pub fn pedal(&mut self, down: bool, mut release: impl FnMut(i16)) {
        self.down = down;
        if down {
            return;
        }
        let mut held = core::mem::take(&mut self.held) & !self.pressed;
        while held != 0 {
            let key = held.trailing_zeros() as i16;
            held &= held - 1;
            release(key);
        }
    }

    /// Up, nothing pressed or held (a reset; the voices are cleared
    /// with it).
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// The controllers an instrument plays from, as they stand.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Expression {
    /// Pitch bend, −1..=1, 0 at rest.
    pub bend: f64,
    /// The mod wheel (CC 1), 0..=1.
    pub mod_wheel: f64,
    /// Channel pressure (aftertouch), 0..=1.
    pub pressure: f64,
    pub sustain: Sustain,
    /// The bend range RPN 0 set, in semitones; `None` until one comes
    /// (the instrument's own range applies).
    pub rpn_bend_range: Option<f64>,
    /// The RPN selected (CC 101, 100), MSB and LSB; 127/127 is none.
    rpn: [u8; 2],
    rpn_msb: u8,
}

const NO_RPN: [u8; 2] = [127, 127];

impl Default for Expression {
    fn default() -> Self {
        Self::new()
    }
}

impl Expression {
    /// Everything at rest: no bend, wheel down, no pressure, pedal up.
    pub const fn new() -> Self {
        Self {
            bend: 0.0,
            mod_wheel: 0.0,
            pressure: 0.0,
            sustain: Sustain::new(),
            rpn_bend_range: None,
            rpn: NO_RPN,
            rpn_msb: 0,
        }
    }

    /// `key` pressed (see [`Sustain::note_on`]).
    pub fn note_on(&mut self, key: i16) {
        self.sustain.note_on(key);
    }

    /// `key` released: true to release it now, false while the pedal
    /// holds it (see [`Sustain::note_off`]).
    pub fn note_off(&mut self, key: i16) -> bool {
        self.sustain.note_off(key)
    }

    /// Take one controller move; `release` is called for each key the
    /// sustain pedal lets go of. CC 64 is down from 0.5 (64 of 127), as
    /// MIDI has it.
    pub fn apply(&mut self, event: &ExpressionEvent, release: impl FnMut(i16)) {
        match event.kind {
            ExpressionKind::Cc {
                cc: SUSTAIN_CC,
                value,
            } => {
                let down = value >= 0.5;
                if down != self.sustain.is_down() {
                    self.sustain.pedal(down, release);
                }
            }
            ExpressionKind::Cc {
                cc: MOD_WHEEL_CC,
                value,
            } => self.mod_wheel = value.clamp(0.0, 1.0),
            // RPN 0, the bend range: select (101, 100), then data entry
            // (6 semitones, 38 cents). An NRPN select (99, 98) deselects.
            ExpressionKind::Cc { cc: 101, value } => self.rpn[0] = seven(value),
            ExpressionKind::Cc { cc: 100, value } => self.rpn[1] = seven(value),
            ExpressionKind::Cc { cc: 98 | 99, .. } => self.rpn = NO_RPN,
            ExpressionKind::Cc { cc: 6, value } if self.rpn == [0, 0] => {
                self.rpn_msb = seven(value);
                self.rpn_bend_range = Some(f64::from(self.rpn_msb));
            }
            ExpressionKind::Cc { cc: 38, value } if self.rpn == [0, 0] => {
                self.rpn_bend_range =
                    Some(f64::from(self.rpn_msb) + f64::from(seven(value)) / 100.0);
            }
            ExpressionKind::Cc { .. } => {}
            ExpressionKind::PitchBend(v) => self.bend = v.clamp(-1.0, 1.0),
            ExpressionKind::Pressure(v) => self.pressure = v.clamp(0.0, 1.0),
        }
    }

    /// The bend range RPN 0 set, semitones, if one has.
    pub fn bend_range(&self) -> Option<f64> {
        self.rpn_bend_range
    }

    /// The bend in semitones: over RPN 0's range once one is sent,
    /// otherwise over the instrument's ±`range`.
    pub fn bend_semitones(&self, range: f64) -> f64 {
        self.bend * self.rpn_bend_range.unwrap_or(range)
    }

    /// The bend as a frequency ratio (see
    /// [`bend_semitones`](Self::bend_semitones)).
    pub fn bend_ratio(&self, range: f64) -> f64 {
        (self.bend_semitones(range) / 12.0).exp2()
    }

    /// Back to rest (a reset).
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

fn seven(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 127.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(cc: u8, value: f64) -> ExpressionEvent {
        ExpressionEvent::new(ExpressionKind::Cc { cc, value })
    }

    fn released(x: &mut Expression, event: ExpressionEvent) -> Vec<i16> {
        let mut out = Vec::new();
        x.apply(&event, |k| out.push(k));
        out
    }

    #[test]
    fn the_pedal_holds_released_keys_until_it_lifts() {
        let mut x = Expression::new();
        x.note_on(60);
        assert!(x.note_off(60), "pedal up: a release is a release");
        assert!(released(&mut x, cc(64, 1.0)).is_empty());
        x.note_on(60);
        x.note_on(64);
        assert!(!x.note_off(60), "held by the pedal");
        assert!(x.sustain.holds(60));
        x.note_on(67);
        assert_eq!(
            released(&mut x, cc(64, 0.0)),
            [60],
            "lifting releases what it held, not what is pressed"
        );
        assert!(
            x.note_off(64) && x.note_off(67),
            "after the lift, releases are releases again"
        );
    }

    #[test]
    fn a_key_struck_again_under_the_pedal_is_a_new_note_held_afresh() {
        let mut x = Expression::new();
        released(&mut x, cc(64, 1.0));
        x.note_on(60);
        assert!(!x.note_off(60));
        x.note_on(60);
        assert!(
            !x.sustain.holds(60),
            "pressed again: the key, not the pedal, holds it"
        );
        assert_eq!(
            released(&mut x, cc(64, 0.0)),
            Vec::<i16>::new(),
            "still pressed at the lift"
        );
        assert!(x.note_off(60));
    }

    #[test]
    fn half_way_is_down_and_repeats_change_nothing() {
        let mut x = Expression::new();
        released(&mut x, cc(64, 64.0 / 127.0));
        assert!(x.sustain.is_down(), "64 of 127 is down");
        x.note_on(50);
        x.note_off(50);
        assert!(released(&mut x, cc(64, 0.9)).is_empty(), "still down");
        assert_eq!(released(&mut x, cc(64, 63.0 / 127.0)), [50]);
    }

    #[test]
    fn bend_wheel_and_pressure_are_tracked() {
        let mut x = Expression::new();
        released(&mut x, ExpressionEvent::new(ExpressionKind::PitchBend(1.0)));
        released(&mut x, cc(1, 0.25));
        released(&mut x, ExpressionEvent::new(ExpressionKind::Pressure(0.5)));
        assert!(
            (x.bend_ratio(DEFAULT_BEND_SEMITONES) - 2f64.powf(2.0 / 12.0)).abs() < 1e-12,
            "+2 semitones"
        );
        assert_eq!((x.mod_wheel, x.pressure), (0.25, 0.5));
        x.reset();
        assert_eq!(x, Expression::new());
    }

    #[test]
    fn rpn_0_sets_the_bend_range() {
        let mut x = Expression::new();
        released(&mut x, ExpressionEvent::new(ExpressionKind::PitchBend(1.0)));
        assert_eq!(
            x.bend_semitones(2.0),
            2.0,
            "the instrument's range until RPN 0"
        );
        for (c, v) in [(101, 0), (100, 0), (6, 12), (38, 50)] {
            released(&mut x, cc(c, f64::from(v) / 127.0));
        }
        assert_eq!((x.bend_range(), x.bend_semitones(2.0)), (Some(12.5), 12.5));
        // Another RPN's data entry, or an NRPN's, leaves it.
        for (c, v) in [(101, 0), (100, 1), (6, 3), (99, 0), (98, 0), (6, 9)] {
            released(&mut x, cc(c, f64::from(v) / 127.0));
        }
        assert_eq!(x.bend_range(), Some(12.5));
    }
}
