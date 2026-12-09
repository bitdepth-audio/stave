//! Channel expression a [`Processor`](super::Processor) receives beside
//! its notes: control changes, pitch bend and channel pressure.

/// One expression message at a frame of the block.
///
/// A block's expression is sorted by `frame`; each frame is below the
/// block's length. How each format receives it:
///
/// - CLAP: `CLAP_EVENT_MIDI` (MIDI 1.0 bytes) on note port 0, merged in
///   time order with the notes and parameter changes.
/// - VST3: through the plugin's `IMidiMapping` to a parameter, as a
///   parameter change at the frame (VST3 has no raw MIDI input).
/// - Audio Units: `MusicDeviceMIDIEvent` at the frame.
/// - Stages: ignored.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Expression {
    pub frame: u32,
    /// MIDI channel, 0..=15.
    pub channel: u8,
    pub kind: ExpressionKind,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ExpressionKind {
    /// Control change `cc` (0..=127) to `value`, 0..=1.
    Cc { cc: u8, value: f32 },
    /// Pitch bend, −1..=1, 0 at rest.
    PitchBend(f32),
    /// Channel pressure (aftertouch), 0..=1.
    Pressure(f32),
}

/// VST3 `ControllerNumbers::kAfterTouch`: channel pressure's controller.
pub const VST3_AFTER_TOUCH: u16 = 128;
/// VST3 `ControllerNumbers::kPitchBend`.
pub const VST3_PITCH_BEND: u16 = 129;
/// Controller numbers VST3's `IMidiMapping` is asked about: 0..=127 and
/// the two above.
pub const VST3_CONTROLLERS: usize = 130;

impl Expression {
    pub const fn new(frame: u32, channel: u8, kind: ExpressionKind) -> Self {
        Self {
            frame,
            channel,
            kind,
        }
    }

    /// The MIDI 1.0 message: status and two data bytes (pressure's second
    /// is 0).
    pub fn midi(&self) -> [u8; 3] {
        let ch = self.channel & 0x0F;
        let seven = |v: f32| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
        match self.kind {
            ExpressionKind::Cc { cc, value } => [0xB0 | ch, cc & 0x7F, seven(value)],
            ExpressionKind::PitchBend(v) => {
                let v = v.clamp(-1.0, 1.0);
                let scale = if v >= 0.0 { 8191.0 } else { 8192.0 };
                let v14 = (8192.0 + v * scale).round() as u16;
                [0xE0 | ch, (v14 & 0x7F) as u8, (v14 >> 7) as u8]
            }
            ExpressionKind::Pressure(v) => [0xD0 | ch, seven(v), 0],
        }
    }

    /// VST3's view: the `ControllerNumbers` entry `IMidiMapping` maps and
    /// the normalized value the mapped parameter takes (pitch bend's
    /// centre is 0.5).
    pub fn vst3(&self) -> (u16, f64) {
        match self.kind {
            ExpressionKind::Cc { cc, value } => {
                (u16::from(cc & 0x7F), f64::from(value.clamp(0.0, 1.0)))
            }
            ExpressionKind::PitchBend(v) => {
                (VST3_PITCH_BEND, (f64::from(v.clamp(-1.0, 1.0)) + 1.0) / 2.0)
            }
            ExpressionKind::Pressure(v) => (VST3_AFTER_TOUCH, f64::from(v.clamp(0.0, 1.0))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_bytes_follow_midi_1() {
        let at = |kind| Expression::new(0, 3, kind);
        assert_eq!(
            at(ExpressionKind::Cc { cc: 64, value: 1.0 }).midi(),
            [0xB3, 64, 127]
        );
        assert_eq!(
            at(ExpressionKind::PitchBend(0.0)).midi(),
            [0xE3, 0, 64],
            "centre is 8192"
        );
        assert_eq!(
            at(ExpressionKind::PitchBend(1.0)).midi(),
            [0xE3, 0x7F, 0x7F]
        );
        assert_eq!(at(ExpressionKind::PitchBend(-1.0)).midi(), [0xE3, 0, 0]);
        assert_eq!(at(ExpressionKind::Pressure(0.5)).midi(), [0xD3, 64, 0]);
        for v in [-1.0_f32, -0.5, 0.0, 0.25, 0.5, 1.0] {
            let expected = stave_core::event::ExpressionEvent {
                channel: 3,
                kind: stave_core::event::ExpressionKind::PitchBend(f64::from(v)),
            }
            .to_midi();
            assert_eq!(at(ExpressionKind::PitchBend(v)).midi(), expected);
        }
    }

    #[test]
    fn vst3_controllers_and_values() {
        let at = |kind| Expression::new(0, 0, kind).vst3();
        assert_eq!(at(ExpressionKind::Cc { cc: 1, value: 0.25 }), (1, 0.25));
        assert_eq!(at(ExpressionKind::PitchBend(0.0)), (VST3_PITCH_BEND, 0.5));
        assert_eq!(at(ExpressionKind::Pressure(1.0)), (VST3_AFTER_TOUCH, 1.0));
    }
}
