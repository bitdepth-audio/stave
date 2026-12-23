//! Portable pitch and harmony values shared by Bloom and stave plugins.

use core::fmt;

/// A pitch class, where C is zero and B is eleven.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PitchClass(u8);

impl PitchClass {
    pub const C: Self = Self(0);
    pub const fn new(value: u8) -> Option<Self> {
        if value < 12 {
            Some(Self(value))
        } else {
            None
        }
    }
    pub const fn value(self) -> u8 {
        self.0
    }
    pub const fn transpose(self, semitones: i8) -> Self {
        Self((self.0 as i16 + semitones as i16).rem_euclid(12) as u8)
    }
}

/// A set of pitch classes stored in the low twelve bits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PitchSet(u16);

impl PitchSet {
    pub const EMPTY: Self = Self(0);
    pub const fn from_bits(bits: u16) -> Option<Self> {
        if bits & !0x0fff == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }
    pub const fn bits(self) -> u16 {
        self.0
    }
    pub const fn contains(self, pitch: PitchClass) -> bool {
        self.0 & (1 << pitch.0) != 0
    }
    pub const fn with(mut self, pitch: PitchClass) -> Self {
        self.0 |= 1 << pitch.0;
        self
    }
}

/// The seven natural modes and the two common minor variants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Major,
    Minor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Locrian,
    HarmonicMinor,
    MelodicMinor,
}

/// A tonic and mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    pub tonic: PitchClass,
    pub mode: Mode,
}

impl Key {
    pub const fn scale(self) -> PitchSet {
        let intervals: [u8; 7] = match self.mode {
            Mode::Major => [0, 2, 4, 5, 7, 9, 11],
            Mode::Minor => [0, 2, 3, 5, 7, 8, 10],
            Mode::Dorian => [0, 2, 3, 5, 7, 9, 10],
            Mode::Phrygian => [0, 1, 3, 5, 7, 8, 10],
            Mode::Lydian => [0, 2, 4, 6, 7, 9, 11],
            Mode::Mixolydian => [0, 2, 4, 5, 7, 9, 10],
            Mode::Locrian => [0, 1, 3, 5, 6, 8, 10],
            Mode::HarmonicMinor => [0, 2, 3, 5, 7, 8, 11],
            Mode::MelodicMinor => [0, 2, 3, 5, 7, 9, 11],
        };
        let mut result = PitchSet::EMPTY;
        let mut i = 0;
        while i < intervals.len() {
            result = result.with(self.tonic.transpose(intervals[i] as i8));
            i += 1;
        }
        result
    }
}

/// Chord tones with an optional bass note. `NONE` represents no chord.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chord {
    pub root: Option<PitchClass>,
    pub tones: PitchSet,
    pub bass: Option<PitchClass>,
}

impl Chord {
    pub const NONE: Self = Self {
        root: None,
        tones: PitchSet::EMPTY,
        bass: None,
    };
    pub const fn new(root: PitchClass, tones: PitchSet, bass: Option<PitchClass>) -> Self {
        Self {
            root: Some(root),
            tones,
            bass,
        }
    }
}

impl fmt::Display for PitchClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            [
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ][self.0 as usize],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_scale_is_transposed_and_has_seven_tones() {
        let scale = Key {
            tonic: PitchClass::new(2).unwrap(),
            mode: Mode::Major,
        }
        .scale();
        assert_eq!(scale.bits().count_ones(), 7);
        assert!(scale.contains(PitchClass::new(2).unwrap()));
        assert!(scale.contains(PitchClass::new(1).unwrap()));
        assert!(!scale.contains(PitchClass::new(3).unwrap()));
    }

    #[test]
    fn pitch_set_rejects_high_bits() {
        assert_eq!(PitchSet::from_bits(0x0fff).unwrap().bits(), 0x0fff);
        assert!(PitchSet::from_bits(0x1000).is_none());
    }
}
