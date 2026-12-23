//! Portable pitch and harmony values shared by Bloom and stave plugins.

use core::fmt;
use core::str::FromStr;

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

/// Fixed-size snapshot of the harmony active at one point in a song.
///
/// The two pitch-class sets are the values plugins need in their audio
/// callback. `key` and `chord` retain the tonic/root in the low four bits,
/// mode/quality in the next four, and use bit 15 to indicate no value.
/// This representation is intentionally `Copy` and allocation-free.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct HarmonyContext {
    pub key: u16,
    pub chord: u16,
    pub scale: PitchSet,
    pub chord_tones: PitchSet,
}

const _: [(); 8] = [(); core::mem::size_of::<HarmonyContext>()];

/// A written pitch keeps its accidental so names round-trip (Bb stays Bb).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpelledPitch {
    pub pitch: PitchClass,
    pub letter: char,
    pub accidental: i8,
}

impl fmt::Display for SpelledPitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.letter.to_string())?;
        match self.accidental {
            -1 => f.write_str("b"),
            0 => Ok(()),
            1 => f.write_str("#"),
            _ => Err(fmt::Error),
        }
    }
}

/// A parsed chord plus the original spelling of its root and slash bass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpelledChord {
    pub chord: Chord,
    pub root: SpelledPitch,
    pub bass: Option<SpelledPitch>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseError {
    pub at: usize,
    pub expected: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected {} at byte {}", self.expected, self.at)
    }
}

impl core::error::Error for ParseError {}

impl FromStr for SpelledChord {
    type Err = ParseError;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse(input)
    }
}

/// Parse a deliberately bounded chord-symbol grammar. Unsupported or
/// ambiguous suffixes are errors; no quality is inferred from a prefix.
pub fn parse(input: &str) -> Result<SpelledChord, ParseError> {
    fn pitch(s: &str, at: usize) -> Result<(SpelledPitch, usize), ParseError> {
        let mut chars = s[at..].char_indices();
        let (offset, letter) = chars.next().ok_or(ParseError {
            at,
            expected: "A-G",
        })?;
        debug_assert_eq!(offset, 0);
        let natural: i32 = match letter.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => {
                return Err(ParseError {
                    at,
                    expected: "A-G",
                })
            }
        };
        let mut end = at + letter.len_utf8();
        let mut accidental: i32 = 0;
        if let Some(ch) = s[end..].chars().next() {
            match ch {
                '#' | '♯' => accidental = 1,
                'b' | '♭' => accidental = -1,
                _ => {}
            }
            if accidental != 0 {
                end += ch.len_utf8();
            }
        }
        Ok((
            SpelledPitch {
                pitch: PitchClass::new((natural + accidental).rem_euclid(12) as u8).unwrap(),
                letter: letter.to_ascii_uppercase(),
                accidental: accidental as i8,
            },
            end,
        ))
    }
    if input == "N.C." || input == "NC" {
        return Err(ParseError {
            at: 0,
            expected: "a chord root",
        });
    }
    let (root, mut at) = pitch(input, 0)?;
    // Build intervals as pitch classes. The parser consumes every suffix byte,
    // so unsupported tokens cannot silently turn into a simpler chord.
    let mut bits = 1u16 | (1 << 4) | (1 << 7);
    let mut major_seventh = false;
    if input[at..].starts_with("maj") {
        at += 3;
        major_seventh = true;
    } else if input[at..].starts_with('M') || input[at..].starts_with('Δ') {
        at += input[at..].chars().next().unwrap().len_utf8();
        major_seventh = true;
    } else if input[at..].starts_with("min") {
        bits &= !(1 << 4);
        bits |= 1 << 3;
        at += 3;
    } else if input[at..].starts_with('m') || input[at..].starts_with('-') {
        bits &= !(1 << 4);
        bits |= 1 << 3;
        at += 1;
    } else if input[at..].starts_with("dim")
        || input[at..].starts_with('°')
        || input[at..].starts_with('ø')
    {
        bits &= !((1 << 4) | (1 << 7));
        bits |= (1 << 3) | (1 << 6);
        if input[at..].starts_with("dim") {
            at += 3;
        } else {
            at += input[at..].chars().next().unwrap().len_utf8();
        }
    } else if input[at..].starts_with("aug") || input[at..].starts_with('+') {
        bits &= !(1 << 7);
        bits |= 1 << 8;
        at += if input[at..].starts_with("aug") { 3 } else { 1 };
    } else if input[at..].starts_with("sus2") {
        bits &= !(1 << 4);
        bits |= 1 << 2;
        at += 4;
    } else if input[at..].starts_with("sus4") || input[at..].starts_with("sus") {
        bits &= !(1 << 4);
        bits |= 1 << 5;
        at += if input[at..].starts_with("sus4") {
            4
        } else {
            3
        };
    } else if input[at..].starts_with('5') {
        bits &= !(1 << 4);
        at += 1;
    }
    let slash = input[at..].find('/').map(|i| at + i);
    let suffix_end = slash.unwrap_or(input.len());
    let mut bass = None;
    let mut suffix = &input[at..suffix_end];
    let parens = suffix.starts_with('(');
    if parens {
        suffix = &suffix[1..];
        at += 1;
    }
    let mut n = 0;
    while n < suffix.len() {
        let t = &suffix[n..];
        if t.starts_with('(') || t.starts_with(')') {
            n += 1;
            continue;
        }
        let mut found = None;
        for (token, semitone, remove) in [
            ("maj7", 11, false),
            ("add9", 2, false),
            ("add11", 5, false),
            ("add13", 9, false),
            ("omit3", 3, true),
            ("omit5", 7, true),
            ("no3", 3, true),
            ("no5", 7, true),
            ("b13", 8, false),
            ("#11", 6, false),
            ("b9", 1, false),
            ("#9", 3, false),
            ("#5", 8, false),
            ("b5", 6, false),
            ("13", 9, false),
            ("11", 5, false),
            ("9", 2, false),
            ("7", 10, false),
            ("6", 9, false),
        ] {
            if t.starts_with(token) {
                found = Some((token.len(), semitone, remove, token));
                break;
            }
        }
        let Some((len, semitone, remove, token)) = found else {
            return Err(ParseError {
                at: at + n,
                expected: "supported chord extension",
            });
        };
        if token == "maj7" {
            bits &= !(1 << 10);
            bits |= 1 << 11;
            major_seventh = true;
        } else if remove {
            bits &= !(1 << semitone);
            if semitone == 3 {
                bits &= !(1 << 4);
            }
        } else if token == "7" || token == "9" || token == "11" || token == "13" {
            if major_seventh {
                bits &= !(1 << 10);
                bits |= 1 << 11;
            } else {
                bits |= 1 << 10;
            }
            if token == "9" || token == "11" || token == "13" {
                bits |= 1 << 2;
            }
            if token == "11" || token == "13" {
                bits |= 1 << 5;
            }
            if token == "13" {
                bits |= 1 << 9;
            }
        } else {
            bits |= 1 << semitone;
        }
        n += len;
        if n < suffix.len() && suffix.as_bytes()[n] == b',' {
            n += 1;
        }
    }
    at += n;
    if let Some(slash_at) = slash {
        if at != slash_at {
            return Err(ParseError {
                at,
                expected: "end of chord quality",
            });
        }
        let (p, end) = pitch(input, slash_at + 1)?;
        bass = Some(p);
        at = end;
    }
    let mut mask = PitchSet::EMPTY;
    for interval in 0..12 {
        if bits & (1 << interval) != 0 {
            mask = mask.with(root.pitch.transpose(interval as i8));
        }
    }
    if at != input.len() {
        return Err(ParseError {
            at,
            expected: "end of chord symbol",
        });
    }
    Ok(SpelledChord {
        chord: Chord::new(root.pitch, mask, bass.map(|p| p.pitch)),
        root,
        bass,
    })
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

    #[test]
    fn parser_preserves_flat_spelling_and_slash_bass() {
        let parsed = parse("Bbmaj7/F").unwrap();
        assert_eq!(parsed.root.to_string(), "Bb");
        assert_eq!(parsed.bass.unwrap().to_string(), "F");
        assert_eq!(parsed.chord.root.unwrap().value(), 10);
        assert_eq!(parsed.chord.bass.unwrap().value(), 5);
        assert!(parsed.chord.tones.contains(PitchClass::new(9).unwrap()));
    }

    #[test]
    fn parser_rejects_unknown_roots_and_trailing_garbage() {
        assert_eq!(parse("H7").unwrap_err().at, 0);
        assert!(parse("Cmaj7#").is_err());
        assert!(parse("C/X").is_err());
    }

    #[test]
    fn parser_reads_extensions_alterations_and_omissions() {
        let c = parse("C7(b9,#11,no5)").unwrap().chord;
        assert!(c.tones.contains(PitchClass::new(10).unwrap()));
        assert!(c.tones.contains(PitchClass::new(1).unwrap()));
        assert!(!c.tones.contains(PitchClass::new(7).unwrap()));
        assert!(parse("Dm(add9)").is_ok());
        assert!(parse("Cø7").is_ok());
    }

    #[test]
    fn parser_does_not_guess_unknown_quality_or_partial_tokens() {
        assert!(parse("Cmajfoo").is_err());
        assert!(parse("C13x").is_err());
        assert!(parse("Cdim7").is_ok());
    }
}
