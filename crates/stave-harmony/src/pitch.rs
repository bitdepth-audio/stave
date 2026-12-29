//! Pitch classes, sets of them, and written (spelled) pitches.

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

    /// The pitch class of MIDI key `key`.
    pub const fn of_key(key: u8) -> Self {
        Self(key % 12)
    }

    pub const fn value(self) -> u8 {
        self.0
    }

    pub const fn transpose(self, semitones: i8) -> Self {
        Self((self.0 as i16 + semitones as i16).rem_euclid(12) as u8)
    }

    /// Semitones up from `from` to `self`, 0..12.
    pub const fn above(self, from: PitchClass) -> u8 {
        (self.0 + 12 - from.0) % 12
    }
}

/// A set of pitch classes stored in the low twelve bits.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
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

    pub const fn len(self) -> u32 {
        self.0.count_ones()
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Every class moved up by `semitones`.
    pub const fn transpose(self, semitones: i8) -> Self {
        let s = (semitones as i16).rem_euclid(12) as u32;
        let wide = (self.0 as u32) << s;
        Self(((wide | (wide >> 12)) & 0x0fff) as u16)
    }

    /// The classes, lowest first.
    pub fn iter(self) -> impl Iterator<Item = PitchClass> {
        (0..12u8).map(PitchClass).filter(move |p| self.contains(*p))
    }
}

/// A written pitch: a letter and at most one sharp or flat. It keeps its
/// accidental so names read back as written (Bb stays Bb, never A#).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SpelledPitch {
    letter: u8,
    accidental: i8,
}

const LETTERS: [u8; 7] = *b"CDEFGAB";
const NATURALS: [i8; 7] = [0, 2, 4, 5, 7, 9, 11];

impl SpelledPitch {
    /// `letter` A–G (upper case) with `accidental` −1 (flat), 0 or +1 (sharp).
    pub const fn new(letter: char, accidental: i8) -> Option<Self> {
        if !letter.is_ascii_uppercase() || accidental < -1 || accidental > 1 {
            return None;
        }
        let l = letter as u8;
        let mut i = 0;
        while i < LETTERS.len() {
            if LETTERS[i] == l {
                return Some(Self {
                    letter: l,
                    accidental,
                });
            }
            i += 1;
        }
        None
    }

    pub const fn letter(self) -> char {
        self.letter as char
    }

    pub const fn accidental(self) -> i8 {
        self.accidental
    }

    pub const fn pitch(self) -> PitchClass {
        let mut i = 0;
        while LETTERS[i] != self.letter {
            i += 1;
        }
        PitchClass::C.transpose(NATURALS[i] + self.accidental)
    }

    /// `pitch` written the usual way: naturals plain, the black keys as
    /// flats when `flats`, else as sharps.
    pub const fn spell(pitch: PitchClass, flats: bool) -> Self {
        let (letter, accidental) = match (pitch.value(), flats) {
            (0, _) => (b'C', 0),
            (1, false) => (b'C', 1),
            (1, true) => (b'D', -1),
            (2, _) => (b'D', 0),
            (3, false) => (b'D', 1),
            (3, true) => (b'E', -1),
            (4, _) => (b'E', 0),
            (5, _) => (b'F', 0),
            (6, false) => (b'F', 1),
            (6, true) => (b'G', -1),
            (7, _) => (b'G', 0),
            (8, false) => (b'G', 1),
            (8, true) => (b'A', -1),
            (9, _) => (b'A', 0),
            (10, false) => (b'A', 1),
            (10, true) => (b'B', -1),
            _ => (b'B', 0),
        };
        Self { letter, accidental }
    }

    /// The pitch spelled as a lead sheet usually writes a chord root with
    /// no key to go by: C# F# but Eb Ab Bb.
    pub const fn lead_sheet(pitch: PitchClass) -> Self {
        Self::spell(pitch, matches!(pitch.value(), 3 | 8 | 10))
    }

    /// Read a pitch at the start of `s`: a letter A–G (upper case), then
    /// `#`, `♯`, `b` or `♭`. Returns it and the bytes it took.
    pub fn read(s: &str) -> Option<(Self, usize)> {
        let mut chars = s.chars();
        let letter = chars.next()?;
        let mut used = letter.len_utf8();
        let accidental = match chars.next() {
            Some(c @ ('#' | '♯')) => {
                used += c.len_utf8();
                1
            }
            Some(c @ ('b' | '♭')) => {
                used += c.len_utf8();
                -1
            }
            _ => 0,
        };
        Some((Self::new(letter, accidental)?, used))
    }
}

impl fmt::Display for SpelledPitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let accidental = match self.accidental {
            -1 => "b",
            1 => "#",
            _ => "",
        };
        write!(f, "{}{accidental}", self.letter())
    }
}

impl fmt::Display for PitchClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        SpelledPitch::lead_sheet(*self).fmt(f)
    }
}
