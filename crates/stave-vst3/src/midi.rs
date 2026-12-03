//! Expression on VST3. VST3 has no MIDI input: a host turns a MIDI
//! controller into a parameter change through the edit controller's
//! `IMidiMapping`. An instrument gets one hidden, non-automatable
//! parameter per controller it maps (the standard VST3 approach), and
//! the processor turns that parameter's points back into the
//! [`ExpressionEvent`]s CLAP and Audio Unit instruments get from MIDI,
//! at their frames.
//!
//! The ids sit in the wrappers' reserved range
//! ([`ParamId::WRAPPER_FIRST`]), so no plugin table collides with them.
//! Every MIDI channel maps to the same parameter (the instruments are
//! not per-note instruments); its events arrive on channel 0.

use core::sync::atomic::{AtomicU64, Ordering};

use stave_core::{ExpressionEvent, ExpressionKind, ParamId};

use crate::sys::ParameterInfo;
use crate::wire_strings::write_utf16_name;

/// VST3 `ControllerNumbers::kAfterTouch`: channel pressure.
pub const AFTER_TOUCH: i16 = 128;
/// VST3 `ControllerNumbers::kPitchBend`.
pub const PITCH_BEND: i16 = 129;

/// VST3 `ParameterInfo::kIsHidden`.
const IS_HIDDEN: i32 = 1 << 4;

/// What one MIDI parameter carries.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Controller {
    Cc(u8),
    Pressure,
    Bend,
}

/// The controllers an instrument maps, in parameter order: the mod
/// wheel, breath, expression, the sustain pedal, channel pressure and
/// pitch bend. Their ids are `WRAPPER_FIRST + index`, forever.
const MAPPED: [(Controller, &str); 6] = [
    (Controller::Cc(1), "MIDI Mod Wheel"),
    (Controller::Cc(2), "MIDI Breath"),
    (Controller::Cc(11), "MIDI Expression"),
    (Controller::Cc(64), "MIDI Sustain"),
    (Controller::Pressure, "MIDI Aftertouch"),
    (Controller::Bend, "MIDI Pitch Bend"),
];

/// How many MIDI parameters an instrument has.
pub const COUNT: usize = MAPPED.len();

fn id_at(index: usize) -> u32 {
    ParamId::WRAPPER_FIRST.0 + index as u32
}

/// The MIDI parameter `id` is, if it is one.
fn index_of(id: u32) -> Option<usize> {
    id.checked_sub(ParamId::WRAPPER_FIRST.0)
        .map(|i| i as usize)
        .filter(|&i| i < COUNT)
}

/// A parameter's normalized value at rest: the bend centred, the rest 0.
fn rest(index: usize) -> f64 {
    if MAPPED[index].0 == Controller::Bend {
        0.5
    } else {
        0.0
    }
}

/// An instrument's MIDI parameters (none for an effect): their last
/// values, for the host's reads.
pub(crate) struct MidiParams {
    exposed: bool,
    values: [AtomicU64; COUNT],
}

impl MidiParams {
    pub fn new(exposed: bool) -> Self {
        Self {
            exposed,
            values: core::array::from_fn(|i| AtomicU64::new(rest(i).to_bits())),
        }
    }

    /// How many parameters it adds to the controller's list.
    pub fn count(&self) -> usize {
        if self.exposed {
            COUNT
        } else {
            0
        }
    }

    /// Whether `id` is one of its parameters.
    pub fn owns(&self, id: u32) -> bool {
        self.exposed && index_of(id).is_some()
    }

    /// The parameter VST3 controller number `controller` drives
    /// (`IMidiMapping::getMidiControllerAssignment`), on any channel.
    pub fn assignment(&self, controller: i16) -> Option<u32> {
        if !self.exposed {
            return None;
        }
        let wanted = match controller {
            AFTER_TOUCH => Controller::Pressure,
            PITCH_BEND => Controller::Bend,
            cc @ 0..=127 => Controller::Cc(cc as u8),
            _ => return None,
        };
        MAPPED.iter().position(|(c, _)| *c == wanted).map(id_at)
    }

    /// Parameter `index` (of [`count`](Self::count))'s info: hidden, not
    /// automatable (a recorded controller is MIDI, not automation).
    pub fn info(&self, index: usize, dest: &mut ParameterInfo) -> bool {
        let Some((_, name)) = MAPPED.get(index).filter(|_| self.exposed) else {
            return false;
        };
        dest.id = id_at(index);
        write_utf16_name(&mut dest.title, name);
        write_utf16_name(&mut dest.short_title, name);
        dest.default_normalized_value = rest(index);
        dest.step_count = 0;
        dest.flags = IS_HIDDEN;
        true
    }

    /// The last value the host set for `id`.
    pub fn normalized(&self, id: u32) -> Option<f64> {
        let i = index_of(id).filter(|_| self.exposed)?;
        Some(f64::from_bits(self.values[i].load(Ordering::Relaxed)))
    }

    /// Remember `value` for `id` (the controller's `setParamNormalized`,
    /// the processor's points); false if `id` is not one of its.
    pub fn set(&self, id: u32, value: f64) -> bool {
        let Some(i) = index_of(id).filter(|_| self.exposed) else {
            return false;
        };
        self.values[i].store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        true
    }

    /// `value` of `id` as text: a controller's 0–127, the bend's −1…+1.
    pub fn text(&self, id: u32, value: f64) -> Option<std::string::String> {
        let i = index_of(id).filter(|_| self.exposed)?;
        Some(match MAPPED[i].0 {
            Controller::Bend => std::format!("{:+.2}", 2.0 * value.clamp(0.0, 1.0) - 1.0),
            _ => std::format!("{}", (value.clamp(0.0, 1.0) * 127.0).round() as u8),
        })
    }

    /// A point of `id` at `value` (normalized) as the event it stands
    /// for; None if `id` is not one of its.
    pub fn event(&self, id: u32, value: f64) -> Option<ExpressionEvent> {
        let i = index_of(id).filter(|_| self.exposed)?;
        let v = value.clamp(0.0, 1.0);
        let kind = match MAPPED[i].0 {
            Controller::Cc(cc) => ExpressionKind::Cc { cc, value: v },
            Controller::Pressure => ExpressionKind::Pressure(v),
            Controller::Bend => ExpressionKind::PitchBend(2.0 * v - 1.0),
        };
        Some(ExpressionEvent::new(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instrument_maps_the_wheel_pedal_pressure_and_bend_to_its_hidden_params() {
        let m = MidiParams::new(true);
        let sustain = m.assignment(64).unwrap();
        let bend = m.assignment(PITCH_BEND).unwrap();
        assert!(
            m.owns(sustain)
                && m.owns(bend)
                && m.assignment(AFTER_TOUCH).is_some()
                && m.assignment(1).is_some()
        );
        assert_eq!(m.assignment(7), None, "volume stays the host's");
        assert!((ParamId::WRAPPER_FIRST.0..ParamId::PROGRAM.0).contains(&sustain));
        assert_eq!(
            m.event(sustain, 1.0).unwrap().kind,
            ExpressionKind::Cc { cc: 64, value: 1.0 }
        );
        assert_eq!(
            m.event(bend, 0.0).unwrap().kind,
            ExpressionKind::PitchBend(-1.0)
        );
        assert_eq!(m.normalized(bend), Some(0.5), "the bend rests centred");
        assert!(m.set(bend, 1.0));
        assert_eq!(m.normalized(bend), Some(1.0));
    }

    #[test]
    fn an_effect_has_none() {
        let m = MidiParams::new(false);
        assert_eq!((m.count(), m.assignment(64)), (0, None));
        assert!(!m.owns(ParamId::WRAPPER_FIRST.0));
    }
}
