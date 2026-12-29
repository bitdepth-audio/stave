//! Chord symbols: what a chord is (root, quality, bass), how it is
//! written, and the pitch classes it sounds.
//!
//! A [`Symbol`] is held in one canonical form, and [`Display`] writes that
//! form so that [`parse`] reads it back to the same value. Spellings that
//! name the same structure meet in it: `Cm7b5`, `Cø` and `Cø7` are all
//! the half-diminished seventh; `C7#5` and `Caug7` are both the augmented
//! seventh. The grammar is bounded on purpose: a suffix it does not know
//! is an error at the byte where it starts, never a simpler chord.
//!
//! [`Display`]: core::fmt::Display

use core::fmt;
use core::str::FromStr;

use crate::pitch::{PitchClass, PitchSet, SpelledPitch};

/// The triad a chord is built on.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Triad {
    Major,
    Minor,
    Diminished,
    Augmented,
    Sus2,
    Sus4,
    /// Root and fifth (`C5`).
    Power,
}

/// The seventh above the triad.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Seventh {
    /// `7`: ten semitones.
    Minor,
    /// `maj7`: eleven semitones.
    Major,
    /// The diminished seventh of `dim7`: nine semitones.
    Diminished,
}

/// The highest stacked extension over a seventh: `9`, `11` or `13`, each
/// bringing the ones below it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Extension {
    Ninth,
    Eleventh,
    Thirteenth,
}

/// A chord tone named on its own: altered (`b9`), added (`add9`) or left
/// out (`no3`). The order is the order they are written in.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Modifier {
    FlatFive,
    SharpFive,
    FlatNine,
    SharpNine,
    SharpEleven,
    FlatThirteen,
    AddNine,
    AddEleven,
    AddThirteen,
    NoThird,
    NoFifth,
}

impl Modifier {
    pub const ALL: [Modifier; 11] = [
        Modifier::FlatFive,
        Modifier::SharpFive,
        Modifier::FlatNine,
        Modifier::SharpNine,
        Modifier::SharpEleven,
        Modifier::FlatThirteen,
        Modifier::AddNine,
        Modifier::AddEleven,
        Modifier::AddThirteen,
        Modifier::NoThird,
        Modifier::NoFifth,
    ];

    const fn bit(self) -> u16 {
        1 << self as u16
    }

    pub const fn name(self) -> &'static str {
        match self {
            Modifier::FlatFive => "b5",
            Modifier::SharpFive => "#5",
            Modifier::FlatNine => "b9",
            Modifier::SharpNine => "#9",
            Modifier::SharpEleven => "#11",
            Modifier::FlatThirteen => "b13",
            Modifier::AddNine => "add9",
            Modifier::AddEleven => "add11",
            Modifier::AddThirteen => "add13",
            Modifier::NoThird => "no3",
            Modifier::NoFifth => "no5",
        }
    }

    const fn is_add(self) -> bool {
        matches!(
            self,
            Modifier::AddNine | Modifier::AddEleven | Modifier::AddThirteen
        )
    }
}

/// A set of [`Modifier`]s.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Modifiers(u16);

impl Modifiers {
    pub const NONE: Self = Self(0);

    pub const fn has(self, m: Modifier) -> bool {
        self.0 & m.bit() != 0
    }

    pub const fn with(self, m: Modifier) -> Self {
        Self(self.0 | m.bit())
    }

    pub const fn without(self, m: Modifier) -> Self {
        Self(self.0 & !m.bit())
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Modifier> {
        Modifier::ALL.into_iter().filter(move |m| self.has(*m))
    }

    /// Every set (for exhaustive tests).
    pub fn every() -> impl Iterator<Item = Modifiers> {
        (0..1u16 << Modifier::ALL.len()).map(Modifiers)
    }
}

/// What kind of chord, apart from its root and bass. Only a consistent
/// combination can be made ([`Quality::new`]); it is held in canonical
/// form (a minor triad with a flat five is the diminished triad).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Quality {
    triad: Triad,
    sixth: bool,
    seventh: Option<Seventh>,
    extension: Option<Extension>,
    modifiers: Modifiers,
}

impl Quality {
    pub const MAJOR: Quality = Quality::plain(Triad::Major, None);
    pub const MINOR: Quality = Quality::plain(Triad::Minor, None);

    const fn plain(triad: Triad, seventh: Option<Seventh>) -> Quality {
        Quality {
            triad,
            sixth: false,
            seventh,
            extension: None,
            modifiers: Modifiers::NONE,
        }
    }

    /// The quality, if the parts make one canonical chord; otherwise why not.
    pub fn new(
        triad: Triad,
        sixth: bool,
        seventh: Option<Seventh>,
        extension: Option<Extension>,
        modifiers: Modifiers,
    ) -> Result<Quality, &'static str> {
        use Modifier::*;
        let q = Quality {
            triad,
            sixth,
            seventh,
            extension,
            modifiers,
        };
        let m = |x| modifiers.has(x);
        if triad == Triad::Power
            && (sixth || seventh.is_some() || extension.is_some() || !modifiers.is_empty())
        {
            return Err("a power chord (5) takes nothing more");
        }
        if extension.is_some() && !matches!(seventh, Some(Seventh::Minor | Seventh::Major)) {
            return Err("a 9, 11 or 13 stacks on a 7 or maj7");
        }
        if seventh == Some(Seventh::Diminished) && (triad != Triad::Diminished || sixth) {
            return Err("the diminished seventh belongs to dim7");
        }
        if sixth && (seventh.is_some() || matches!(triad, Triad::Sus2 | Triad::Sus4)) {
            return Err("a 6 goes on a triad without a seventh or sus");
        }
        let (flat5, sharp5) = (m(FlatFive), m(SharpFive));
        match triad {
            Triad::Diminished | Triad::Augmented if flat5 || sharp5 => {
                return Err("dim and aug already alter the fifth")
            }
            Triad::Minor if flat5 && !sharp5 => return Err("not canonical: m(b5) is dim"),
            Triad::Major if sharp5 && !flat5 => return Err("not canonical: (#5) is aug"),
            _ => {}
        }
        if (m(FlatFive) || m(SharpFive)) && m(NoFifth) {
            return Err("an altered fifth cannot also be left out");
        }
        if m(NoThird) && triad != Triad::Major {
            return Err("no3 goes on a major or minor chord");
        }
        if m(NoFifth)
            && !matches!(
                triad,
                Triad::Major | Triad::Minor | Triad::Sus2 | Triad::Sus4
            )
        {
            return Err("no5 goes on a chord with a perfect fifth");
        }
        if (m(FlatNine) || m(SharpNine)) && extension == Some(Extension::Ninth) {
            return Err("a 9 chord's ninth cannot also be altered");
        }
        if m(SharpEleven) && extension == Some(Extension::Eleventh) {
            return Err("an 11 chord's eleventh cannot also be raised");
        }
        if m(FlatThirteen) && extension == Some(Extension::Thirteenth) {
            return Err("a 13 chord's thirteenth cannot also be lowered");
        }
        if m(AddNine)
            && (extension.is_some() || m(FlatNine) || m(SharpNine) || triad == Triad::Sus2)
        {
            return Err("add9 on a chord that has a ninth already");
        }
        if m(AddEleven)
            && (extension >= Some(Extension::Eleventh) || m(SharpEleven) || triad == Triad::Sus4)
        {
            return Err("add11 on a chord that has an eleventh already");
        }
        if m(AddThirteen) && (extension == Some(Extension::Thirteenth) || m(FlatThirteen) || sixth)
        {
            return Err("add13 on a chord that has a thirteenth already");
        }
        Ok(q)
    }

    pub const fn triad(self) -> Triad {
        self.triad
    }
    pub const fn sixth(self) -> bool {
        self.sixth
    }
    pub const fn seventh(self) -> Option<Seventh> {
        self.seventh
    }
    pub const fn extension(self) -> Option<Extension> {
        self.extension
    }
    pub const fn modifiers(self) -> Modifiers {
        self.modifiers
    }

    /// Every canonical quality (for exhaustive tests).
    pub fn every() -> impl Iterator<Item = Quality> {
        use Triad::*;
        let triads = [Major, Minor, Diminished, Augmented, Sus2, Sus4, Power];
        let sevenths = [
            None,
            Some(Seventh::Minor),
            Some(Seventh::Major),
            Some(Seventh::Diminished),
        ];
        let extensions = [
            None,
            Some(Extension::Ninth),
            Some(Extension::Eleventh),
            Some(Extension::Thirteenth),
        ];
        triads.into_iter().flat_map(move |t| {
            [false, true].into_iter().flat_map(move |six| {
                sevenths.into_iter().flat_map(move |s| {
                    extensions.into_iter().flat_map(move |e| {
                        Modifiers::every().filter_map(move |m| Quality::new(t, six, s, e, m).ok())
                    })
                })
            })
        })
    }

    /// The intervals above the root (0 = the root).
    pub fn intervals(self) -> PitchSet {
        use Modifier::*;
        let m = |x| self.modifiers.has(x);
        let mut i = PitchSet::EMPTY.with(PitchClass::C);
        let mut add = |s: u8| i = i.with(PitchClass::C.transpose(s as i8));
        if !m(NoThird) {
            match self.triad {
                Triad::Major | Triad::Augmented => add(4),
                Triad::Minor | Triad::Diminished => add(3),
                Triad::Sus2 => add(2),
                Triad::Sus4 => add(5),
                Triad::Power => {}
            }
        }
        match self.triad {
            Triad::Diminished => add(6),
            Triad::Augmented => add(8),
            _ if m(FlatFive) || m(SharpFive) => {
                if m(FlatFive) {
                    add(6);
                }
                if m(SharpFive) {
                    add(8);
                }
            }
            _ if m(NoFifth) => {}
            _ => add(7),
        }
        if self.sixth {
            add(9);
        }
        match self.seventh {
            Some(Seventh::Minor) => add(10),
            Some(Seventh::Major) => add(11),
            Some(Seventh::Diminished) => add(9),
            None => {}
        }
        let ext = self.extension;
        if m(FlatNine) || m(SharpNine) {
            if m(FlatNine) {
                add(1);
            }
            if m(SharpNine) {
                add(3);
            }
        } else if ext.is_some() || m(AddNine) {
            add(2);
        }
        if m(SharpEleven) {
            add(6);
        } else if ext >= Some(Extension::Eleventh) || m(AddEleven) {
            add(5);
        }
        if m(FlatThirteen) {
            add(8);
        } else if ext == Some(Extension::Thirteenth) || m(AddThirteen) {
            add(9);
        }
        i
    }
}

/// A chord symbol: a spelled root, a quality and an optional slash bass.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Symbol {
    pub root: SpelledPitch,
    pub quality: Quality,
    /// The bass when it is not the root (`C/E`); `None` for root position.
    pub bass: Option<SpelledPitch>,
}

impl Symbol {
    pub fn new(root: SpelledPitch, quality: Quality, bass: Option<SpelledPitch>) -> Symbol {
        Symbol {
            root,
            quality,
            bass,
        }
    }

    /// The pitch classes the chord sounds (a slash bass included).
    pub fn tones(&self) -> PitchSet {
        let t = self
            .quality
            .intervals()
            .transpose(self.root.pitch().value() as i8);
        match self.bass {
            Some(b) => t.with(b.pitch()),
            None => t,
        }
    }
}

/// Where and why a name was not read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseError {
    /// The byte offset in the name.
    pub at: usize,
    pub expected: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at byte {})", self.expected, self.at)
    }
}

impl core::error::Error for ParseError {}

/// The written forms of "no chord".
pub const NO_CHORD: [&str; 2] = ["N.C.", "NC"];

/// A chord name, or one of [`NO_CHORD`] for none.
pub fn parse_or_none(input: &str) -> Result<Option<Symbol>, ParseError> {
    if NO_CHORD.contains(&input) {
        Ok(None)
    } else {
        parse(input).map(Some)
    }
}

/// Read a chord symbol such as `Bbmaj7/F`, `C7(b9,#11)`, `F#m7b5` or
/// `Dsus4`. See the module docs for what is accepted.
pub fn parse(input: &str) -> Result<Symbol, ParseError> {
    Parser { s: input, at: 0 }.chord()
}

struct Parser<'a> {
    s: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.s[self.at..]
    }

    /// Take `token` if the rest starts with it.
    fn eat(&mut self, token: &str) -> bool {
        if self.rest().starts_with(token) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn eat_any(&mut self, tokens: &[&str]) -> bool {
        tokens.iter().any(|t| self.eat(t))
    }

    fn fail<T>(&self, expected: &'static str) -> Result<T, ParseError> {
        Err(ParseError {
            at: self.at,
            expected,
        })
    }

    fn pitch(&mut self, expected: &'static str) -> Result<SpelledPitch, ParseError> {
        match SpelledPitch::read(self.rest()) {
            Some((p, used)) => {
                self.at += used;
                Ok(p)
            }
            None => self.fail(expected),
        }
    }

    /// `7`, `9`, `11` or `13` as a seventh's extension; `None` if absent.
    fn stack(&mut self) -> Option<Option<Extension>> {
        if self.eat("13") {
            Some(Some(Extension::Thirteenth))
        } else if self.eat("11") {
            Some(Some(Extension::Eleventh))
        } else if self.eat("9") {
            Some(Some(Extension::Ninth))
        } else if self.eat("7") {
            Some(None)
        } else {
            None
        }
    }

    fn chord(mut self) -> Result<Symbol, ParseError> {
        let root = self.pitch("a root A-G")?;
        let mut triad = Triad::Major;
        let mut sixth = false;
        let mut seventh = None;
        let mut extension = None;
        let mut modifiers = Modifiers::NONE;
        let quality_at = self.at;
        // A major seventh after a minor triad: mmaj7, mM7, mΔ7, m(maj7).
        let major_seventh = |p: &mut Self| {
            if p.eat("(maj7)") {
                return Ok(Some(None));
            }
            if p.eat_any(&["maj", "Maj", "M", "Δ"]) {
                return match p.stack() {
                    Some(e) => Ok(Some(e)),
                    None => p.fail("7, 9, 11 or 13 after maj"),
                };
            }
            Ok(None)
        };
        if self.rest().starts_with('5') {
            self.at += 1;
            triad = Triad::Power;
        } else if self.eat_any(&["maj", "Maj"]) {
            if let Some(e) = self.stack() {
                seventh = Some(Seventh::Major);
                extension = e;
            }
        } else if self.eat_any(&["min", "m", "-"]) {
            triad = Triad::Minor;
            if let Some(e) = major_seventh(&mut self)? {
                seventh = Some(Seventh::Major);
                extension = e;
            }
        } else if self.eat("M") {
            if let Some(e) = self.stack() {
                seventh = Some(Seventh::Major);
                extension = e;
            }
        } else if self.eat("Δ") {
            seventh = Some(Seventh::Major);
            extension = self.stack().flatten();
        } else if !self.rest().starts_with("omit") && self.eat_any(&["dim", "°", "o"]) {
            triad = Triad::Diminished;
            if self.eat("7") {
                seventh = Some(Seventh::Diminished);
            } else if self.rest().starts_with(|c: char| c.is_ascii_digit()) {
                return self.fail("dim or dim7 (other numbers on dim are ambiguous)");
            }
        } else if self.eat("ø") {
            triad = Triad::Diminished;
            seventh = Some(Seventh::Minor);
            if let Some(e) = self.stack() {
                extension = e;
            }
        } else if self.eat_any(&["aug", "+"]) {
            triad = Triad::Augmented;
            if let Some(e) = major_seventh(&mut self)? {
                seventh = Some(Seventh::Major);
                extension = e;
            }
        }
        // The number, unless the quality has set the seventh.
        if seventh.is_none() && triad != Triad::Power {
            if self.eat_any(&["6/9", "69"]) {
                sixth = true;
                modifiers = modifiers.with(Modifier::AddNine);
            } else if self.eat("6") {
                sixth = true;
            } else if let Some(e) = self.stack() {
                seventh = Some(Seventh::Minor);
                extension = e;
            }
        }
        if self.eat("sus") {
            if triad != Triad::Major {
                return Err(ParseError {
                    at: self.at - 3,
                    expected: "sus on a plain (major) chord",
                });
            }
            triad = if self.eat("2") {
                Triad::Sus2
            } else {
                self.eat("4");
                Triad::Sus4
            };
        }
        modifiers = self.modifiers(modifiers)?;
        let bass = if self.eat("/") {
            Some(self.pitch("a bass note A-G after /")?)
        } else {
            None
        };
        if !self.rest().is_empty() {
            return self.fail("the end of the chord");
        }
        // Meet the canonical form.
        if triad == Triad::Minor
            && modifiers.has(Modifier::FlatFive)
            && !modifiers.has(Modifier::SharpFive)
        {
            triad = Triad::Diminished;
            modifiers = modifiers.without(Modifier::FlatFive);
        }
        if triad == Triad::Major
            && modifiers.has(Modifier::SharpFive)
            && !modifiers.has(Modifier::FlatFive)
        {
            triad = Triad::Augmented;
            modifiers = modifiers.without(Modifier::SharpFive);
        }
        if triad == Triad::Minor && modifiers.has(Modifier::NoThird) {
            triad = Triad::Major;
        }
        let quality =
            Quality::new(triad, sixth, seventh, extension, modifiers).map_err(|e| ParseError {
                at: quality_at,
                expected: e,
            })?;
        let bass = bass.filter(|b| *b != root);
        Ok(Symbol::new(root, quality, bass))
    }

    /// Altered, added and omitted tones, bare (`7b9#11`) or in brackets
    /// separated by commas (`7(b9,#11)`).
    fn modifiers(&mut self, mut set: Modifiers) -> Result<Modifiers, ParseError> {
        const TOKENS: [(&[&str], Modifier); 11] = [
            (&["b5", "♭5", "-5"], Modifier::FlatFive),
            (&["#5", "♯5", "+5"], Modifier::SharpFive),
            (&["b9", "♭9"], Modifier::FlatNine),
            (&["#9", "♯9"], Modifier::SharpNine),
            (&["#11", "♯11"], Modifier::SharpEleven),
            (&["b13", "♭13"], Modifier::FlatThirteen),
            (&["add9", "add2"], Modifier::AddNine),
            (&["add11", "add4"], Modifier::AddEleven),
            (&["add13"], Modifier::AddThirteen),
            (&["no3", "omit3"], Modifier::NoThird),
            (&["no5", "omit5"], Modifier::NoFifth),
        ];
        let mut open = false;
        loop {
            if !open && self.eat("(") {
                open = true;
                continue;
            }
            if open && self.eat(")") {
                open = false;
                continue;
            }
            if open && self.eat_any(&[",", " "]) {
                continue;
            }
            let at = self.at;
            let Some(&(_, m)) = TOKENS.iter().find(|(names, _)| self.eat_any(names)) else {
                break;
            };
            if set.has(m) {
                return Err(ParseError {
                    at,
                    expected: "each altered, added or omitted tone once",
                });
            }
            set = set.with(m);
        }
        if open {
            return self.fail("`)` or a tone such as b9, #11, add9 or no3");
        }
        Ok(set)
    }
}

impl FromStr for Symbol {
    type Err = ParseError;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse(input)
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let q = self;
        let number = |f: &mut fmt::Formatter<'_>| -> fmt::Result {
            if q.sixth {
                f.write_str(if q.modifiers.has(Modifier::AddNine) {
                    "6/9"
                } else {
                    "6"
                })?;
            }
            if let Some(s) = q.seventh {
                if s == Seventh::Major {
                    f.write_str("maj")?;
                }
                f.write_str(match q.extension {
                    None => "7",
                    Some(Extension::Ninth) => "9",
                    Some(Extension::Eleventh) => "11",
                    Some(Extension::Thirteenth) => "13",
                })?;
            }
            Ok(())
        };
        let bare = !q.sixth && q.seventh.is_none();
        match q.triad {
            Triad::Power => f.write_str("5")?,
            Triad::Diminished if q.seventh == Some(Seventh::Diminished) => f.write_str("dim7")?,
            Triad::Diminished if bare => f.write_str("dim")?,
            Triad::Augmented if bare => f.write_str("aug")?,
            Triad::Diminished => {
                f.write_str("m")?;
                number(f)?;
                f.write_str("b5")?;
            }
            Triad::Augmented => {
                number(f)?;
                f.write_str("#5")?;
            }
            Triad::Minor => {
                f.write_str("m")?;
                number(f)?;
            }
            Triad::Major | Triad::Sus2 | Triad::Sus4 => number(f)?,
        }
        match q.triad {
            Triad::Sus2 => f.write_str("sus2")?,
            Triad::Sus4 => f.write_str("sus4")?,
            _ => {}
        }
        let shown = |m: &Modifier| !(q.sixth && *m == Modifier::AddNine);
        let mut mods = q.modifiers.iter().filter(shown).peekable();
        if mods.peek().is_none() {
            return Ok(());
        }
        // Bare after a number (`7b9#11`, `sus4add9`) as lead sheets write
        // them, or when only added; bracketed after a letter, where a bare
        // flat would join the root (`C(b5)`, not the C-flat power chord
        // `Cb5`), and whenever a tone is left out.
        let after_number =
            q.sixth || q.seventh.is_some() || matches!(q.triad, Triad::Sus2 | Triad::Sus4);
        let omits = q.modifiers.has(Modifier::NoThird) || q.modifiers.has(Modifier::NoFifth);
        if !omits && (after_number || q.modifiers.iter().filter(shown).all(Modifier::is_add)) {
            return mods.try_for_each(|m| f.write_str(m.name()));
        }
        f.write_str("(")?;
        for (i, m) in mods.enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            f.write_str(m.name())?;
        }
        f.write_str(")")
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.root, self.quality)?;
        if let Some(b) = self.bass {
            write!(f, "/{b}")?;
        }
        Ok(())
    }
}
