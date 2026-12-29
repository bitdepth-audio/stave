//! Keys: a spelled tonic and a mode, written `D minor` or `F# dorian`.

use core::fmt;
use core::str::FromStr;

use crate::chord::ParseError;
use crate::pitch::{PitchSet, SpelledPitch};

/// The seven natural modes and the two common minor variants.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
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

impl Mode {
    pub const ALL: [Mode; 9] = [
        Mode::Major,
        Mode::Minor,
        Mode::Dorian,
        Mode::Phrygian,
        Mode::Lydian,
        Mode::Mixolydian,
        Mode::Locrian,
        Mode::HarmonicMinor,
        Mode::MelodicMinor,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Mode::Major => "major",
            Mode::Minor => "minor",
            Mode::Dorian => "dorian",
            Mode::Phrygian => "phrygian",
            Mode::Lydian => "lydian",
            Mode::Mixolydian => "mixolydian",
            Mode::Locrian => "locrian",
            Mode::HarmonicMinor => "harmonic minor",
            Mode::MelodicMinor => "melodic minor",
        }
    }

    /// The scale's seven steps in semitones above the tonic.
    pub const fn steps(self) -> [u8; 7] {
        match self {
            Mode::Major => [0, 2, 4, 5, 7, 9, 11],
            Mode::Minor => [0, 2, 3, 5, 7, 8, 10],
            Mode::Dorian => [0, 2, 3, 5, 7, 9, 10],
            Mode::Phrygian => [0, 1, 3, 5, 7, 8, 10],
            Mode::Lydian => [0, 2, 4, 6, 7, 9, 11],
            Mode::Mixolydian => [0, 2, 4, 5, 7, 9, 10],
            Mode::Locrian => [0, 1, 3, 5, 6, 8, 10],
            Mode::HarmonicMinor => [0, 2, 3, 5, 7, 8, 11],
            Mode::MelodicMinor => [0, 2, 3, 5, 7, 9, 11],
        }
    }

    pub(crate) const fn index(self) -> u8 {
        self as u8
    }

    pub(crate) const fn from_index(i: u8) -> Option<Mode> {
        if (i as usize) < Mode::ALL.len() {
            Some(Mode::ALL[i as usize])
        } else {
            None
        }
    }
}

/// A tonic and mode.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Key {
    pub tonic: SpelledPitch,
    pub mode: Mode,
}

impl Key {
    pub const fn new(tonic: SpelledPitch, mode: Mode) -> Key {
        Key { tonic, mode }
    }

    pub fn scale(self) -> PitchSet {
        let tonic = self.tonic.pitch();
        self.mode
            .steps()
            .into_iter()
            .fold(PitchSet::EMPTY, |s, step| {
                s.with(tonic.transpose(step as i8))
            })
    }

    /// Whether this key's signature is written in flats (F major, D minor,
    /// and the modes that share their notes). Picks the spelling of notes
    /// detected in it.
    pub fn uses_flats(self) -> bool {
        if self.tonic.accidental() != 0 {
            return self.tonic.accidental() < 0;
        }
        // How far the tonic sits above its relative major's.
        let degree = match self.mode {
            Mode::Major => 0,
            Mode::Dorian => 2,
            Mode::Phrygian => 4,
            Mode::Lydian => 5,
            Mode::Mixolydian => 7,
            Mode::Minor | Mode::HarmonicMinor | Mode::MelodicMinor => 9,
            Mode::Locrian => 11,
        };
        let relative = self.tonic.pitch().transpose(-degree).value();
        // F, Bb, Eb, Ab, Db, Gb majors are flat keys.
        matches!(relative, 5 | 10 | 3 | 8 | 1 | 6)
    }
}

/// Read a key: a tonic (`D`, `F#`, `Bb`) and a mode word, any case:
/// `major` (or `maj`, `ionian`, or nothing), `minor` (or `min`, `m`,
/// `aeolian`), `dorian`, `phrygian`, `lydian`, `mixolydian`, `locrian`,
/// `harmonic minor`, `melodic minor`.
pub fn parse_key(input: &str) -> Result<Key, ParseError> {
    let (tonic, used) = SpelledPitch::read(input).ok_or(ParseError {
        at: 0,
        expected: "a tonic A-G",
    })?;
    let rest = &input[used..];
    let word = rest.trim_start();
    let at = input.len() - word.len();
    let lower = word.to_ascii_lowercase();
    let mode = match lower.as_str() {
        "" | "major" | "maj" | "ionian" => Mode::Major,
        "m" | "minor" | "min" | "aeolian" => Mode::Minor,
        _ if word == "M" => Mode::Major,
        "dorian" => Mode::Dorian,
        "phrygian" => Mode::Phrygian,
        "lydian" => Mode::Lydian,
        "mixolydian" => Mode::Mixolydian,
        "locrian" => Mode::Locrian,
        "harmonic minor" => Mode::HarmonicMinor,
        "melodic minor" => Mode::MelodicMinor,
        _ => {
            return Err(ParseError {
                at,
                expected: "a mode: major, minor, dorian, phrygian, lydian, mixolydian, locrian, harmonic minor or melodic minor",
            })
        }
    };
    if word == "m" && rest.starts_with(' ') {
        return Err(ParseError {
            at,
            expected: "`minor` (a lone m goes right after the tonic: Dm)",
        });
    }
    Ok(Key::new(tonic, mode))
}

impl FromStr for Key {
    type Err = ParseError;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse_key(input)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.tonic, self.mode.name())
    }
}
