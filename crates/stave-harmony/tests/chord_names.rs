//! Chord-symbol reading and writing: a table of names with the tones a
//! musician would play for them, a table of names that must be refused
//! (and where), and every canonical quality written and read back.

use stave_harmony::{
    parse, parse_key, parse_or_none, HarmonyContext, Key, Mode, PitchClass, PitchSet, Quality,
    SpelledPitch, Symbol,
};

fn set(names: &str) -> PitchSet {
    names.split_whitespace().fold(PitchSet::EMPTY, |s, n| {
        let (p, used) = SpelledPitch::read(n).unwrap_or_else(|| panic!("bad note {n}"));
        assert_eq!(used, n.len(), "bad note {n}");
        s.with(p.pitch())
    })
}

fn names(s: PitchSet) -> String {
    s.iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Name, then the chord's tones (any order, any spelling).
const TABLE: &[(&str, &str)] = &[
    ("C", "C E G"),
    ("Cm", "C Eb G"),
    ("Cmin", "C Eb G"),
    ("C-", "C Eb G"),
    ("CM", "C E G"),
    ("Cmaj", "C E G"),
    ("Cdim", "C Eb Gb"),
    ("C°", "C Eb Gb"),
    ("Co", "C Eb Gb"),
    ("Caug", "C E G#"),
    ("C+", "C E G#"),
    ("Csus2", "C D G"),
    ("Csus4", "C F G"),
    ("Csus", "C F G"),
    ("C5", "C G"),
    ("C6", "C E G A"),
    ("Cm6", "C Eb G A"),
    ("C6/9", "C E G A D"),
    ("C69", "C E G A D"),
    ("C6add9", "C E G A D"),
    ("Cm6/9", "C Eb G A D"),
    ("C7", "C E G Bb"),
    ("Cmaj7", "C E G B"),
    ("CM7", "C E G B"),
    ("CMaj7", "C E G B"),
    ("CΔ7", "C E G B"),
    ("CΔ", "C E G B"),
    ("Cm7", "C Eb G Bb"),
    ("C-7", "C Eb G Bb"),
    ("Cmin7", "C Eb G Bb"),
    ("CmM7", "C Eb G B"),
    ("Cmmaj7", "C Eb G B"),
    ("Cminmaj7", "C Eb G B"),
    ("Cm(maj7)", "C Eb G B"),
    ("C-Δ7", "C Eb G B"),
    ("Cdim7", "C Eb Gb A"),
    ("C°7", "C Eb Gb A"),
    ("Co7", "C Eb Gb A"),
    ("Cm7b5", "C Eb Gb Bb"),
    ("Cm7(b5)", "C Eb Gb Bb"),
    ("Cø", "C Eb Gb Bb"),
    ("Cø7", "C Eb Gb Bb"),
    ("C7b5", "C E Gb Bb"),
    ("C7#5", "C E G# Bb"),
    ("C7+5", "C E G# Bb"),
    ("Caug7", "C E G# Bb"),
    ("C+7", "C E G# Bb"),
    ("Cmaj7#5", "C E G# B"),
    ("C+M7", "C E G# B"),
    ("Caugmaj7", "C E G# B"),
    ("C9", "C E G Bb D"),
    ("Cmaj9", "C E G B D"),
    ("Cm9", "C Eb G Bb D"),
    ("CmM9", "C Eb G B D"),
    ("C11", "C E G Bb D F"),
    ("Cm11", "C Eb G Bb D F"),
    ("C13", "C E G Bb D F A"),
    ("Cmaj13", "C E G B D F A"),
    ("Cm13", "C Eb G Bb D F A"),
    ("C7b9", "C E G Bb Db"),
    ("C7#9", "C E G Bb D#"),
    ("C7(b9,#9)", "C E G Bb Db D#"),
    ("C7b9#9", "C E G Bb Db D#"),
    ("C7#11", "C E G Bb F#"),
    ("C9#11", "C E G Bb D F#"),
    ("C13#11", "C E G Bb D F# A"),
    ("C7b13", "C E G Bb Ab"),
    ("C7(b9,b13)", "C E G Bb Db Ab"),
    ("C7(b9 b13)", "C E G Bb Db Ab"),
    ("C13b9", "C E G Bb Db F A"),
    ("C7b5b9", "C E Gb Bb Db"),
    ("C7(b5,#5)", "C E Gb G# Bb"),
    ("Cadd9", "C E G D"),
    ("Cadd2", "C E G D"),
    ("Cmadd9", "C Eb G D"),
    ("Cm(add9)", "C Eb G D"),
    ("Cadd11", "C E G F"),
    ("Cadd4", "C E G F"),
    ("Cadd13", "C E G A"),
    ("Cadd9add11", "C E G D F"),
    ("C(no3)", "C G"),
    ("Cm(no3)", "C G"),
    ("C7(no3)", "C G Bb"),
    ("C7(no5)", "C E Bb"),
    ("C7omit5", "C E Bb"),
    ("Cmaj7(no5)", "C E B"),
    ("C7sus4", "C F G Bb"),
    ("C7sus", "C F G Bb"),
    ("C9sus4", "C F G Bb D"),
    ("C13sus4", "C F G Bb D A"),
    ("C7sus2", "C D G Bb"),
    ("C7sus4(b9)", "C F G Bb Db"),
    ("Cm9b5", "C Eb Gb Bb D"),
    ("Cø9", "C Eb Gb Bb D"),
    ("C(b5)", "C E Gb"),
    ("Cm#5", "C Eb G#"),
    ("Cmaj7(#11)", "C E G B F#"),
    ("Cmaj9#11", "C E G B D F#"),
    ("C7(add13)", "C E G Bb A"),
    ("C/E", "C E G"),
    ("C/G", "C E G"),
    ("C/Bb", "C E G Bb"),
    ("Am7/G", "A C E G"),
    ("D/F#", "D F# A"),
    ("G7/F", "G B D F"),
    ("Bbmaj7/F", "Bb D F A"),
    ("Fm/Ab", "F Ab C"),
    ("C/D", "C E G D"),
    ("Db", "Db F Ab"),
    ("C#m", "C# E G#"),
    ("F#7", "F# A# C# E"),
    ("Gb7", "Gb Bb Db E"),
    ("Ebmaj7", "Eb G Bb D"),
    ("Abm7", "Ab B Eb Gb"),
    ("Bbm", "Bb Db F"),
    ("B7b9", "B D# F# A C"),
    ("E9", "E G# B D F#"),
    ("A13", "A C# E G B D F#"),
    ("Dm7b5", "D F Ab C"),
    ("G#dim7", "G# B D F"),
    ("F#m7b5", "F# A C E"),
    ("Bb7#9", "Bb D F Ab C#"),
    ("Eb6", "Eb G Bb C"),
    ("Ab69", "Ab C Eb F Bb"),
    ("Cb", "B D# F#"),
    ("E#m", "F Ab C"),
    ("C♯m7", "C# E G# B"),
    ("B♭maj7", "Bb D F A"),
    ("E♭7♭9", "Eb G Bb Db E"),
    ("Dm7", "D F A C"),
    ("Emaj7", "E G# B D#"),
    ("Fsus4", "F Bb C"),
    ("Gsus2", "G A D"),
    ("Aaug", "A C# F"),
    ("Bdim", "B D F"),
    ("F6", "F A C D"),
    ("Gm6", "G Bb D E"),
    ("A7sus4", "A D E G"),
    ("Dadd9", "D F# A E"),
    ("Em9", "E G B D F#"),
    ("F#m11", "F# A C# E G# B"),
    ("G13", "G B D F A C E"),
    ("Bbmaj9", "Bb D F A C"),
    ("Eb7#5", "Eb G B Db"),
    ("Ab7b5", "Ab C D Gb"),
    ("Db9#11", "Db F Ab B Eb G"),
    ("Gb6/9", "Gb Bb Db Eb Ab"),
    ("Bm7", "B D F# A"),
    ("C#7", "C# F G# B"),
    ("F#dim", "F# A C"),
    ("Ebdim7", "Eb Gb A C"),
];

#[test]
fn every_name_in_the_table_has_its_tones() {
    assert!(TABLE.len() >= 150, "the table has {} names", TABLE.len());
    let mut wrong = Vec::new();
    for (name, tones) in TABLE {
        match parse(name) {
            Ok(s) if s.tones() == set(tones) => {}
            Ok(s) => wrong.push(format!(
                "{name}: {} (want {})",
                names(s.tones()),
                names(set(tones))
            )),
            Err(e) => wrong.push(format!("{name}: {e}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn names_that_mean_the_same_chord_read_as_the_same_symbol() {
    for group in [
        &["Cm7b5", "Cø", "Cø7", "Cm7(b5)", "C-7b5"][..],
        &["C7#5", "Caug7", "C+7", "C7(#5)"],
        &["Cmaj7", "CM7", "CΔ7", "CΔ", "CMaj7"],
        &["CmM7", "Cm(maj7)", "Cmmaj7", "C-Δ7"],
        &["Csus", "Csus4"],
        &["C6/9", "C69", "C6add9"],
        &["Cdim7", "C°7", "Co7"],
        &["C/C", "C"],
    ] {
        let first = parse(group[0]).unwrap();
        for name in group {
            assert_eq!(parse(name).unwrap(), first, "{name} vs {}", group[0]);
        }
    }
}

#[test]
fn spelling_is_kept_and_enharmonic_names_give_the_same_tones() {
    for (a, b) in [
        ("C#7", "Db7"),
        ("F#m", "Gbm"),
        ("A#dim7", "Bbdim7"),
        ("G#maj7/B#", "Abmaj7/C"),
    ] {
        let (x, y) = (parse(a).unwrap(), parse(b).unwrap());
        assert_eq!(x.tones(), y.tones(), "{a} {b}");
        assert_eq!(x.to_string(), a);
        assert_eq!(y.to_string(), b);
    }
    assert_eq!(parse("Bbmaj7/F").unwrap().to_string(), "Bbmaj7/F");
    assert_eq!(parse("B♭maj7").unwrap().to_string(), "Bbmaj7");
}

#[test]
fn names_outside_the_grammar_are_refused_where_they_go_wrong() {
    for (name, at) in [
        ("H7", 0),
        ("c", 0),
        ("", 0),
        ("Cmaj7#", 5),
        ("C/X", 2),
        ("C/", 2),
        ("Cmajfoo", 4),
        ("C13x", 3),
        ("Cdim9", 4),
        ("Cdim6", 4),
        ("Cmsus4", 2),
        ("C7alt", 2),
        ("Am(maj9)", 3),
        ("C7(b9", 5),
        ("C7b9b9", 4),
        ("C 7", 1),
        ("Cmaj7 ", 5),
        ("C#b", 2),
        ("Cbb", 2),
        ("C7/9", 3),
        ("C(no3)m", 6),
    ] {
        let e = parse(name).expect_err(name);
        assert_eq!(e.at, at, "{name}: {e}");
    }
    // Consistent spelling, inconsistent chord: refused for what is wrong.
    for name in [
        "C9b9",
        "C13b13",
        "C11#11",
        "Caug(#5)",
        "Cdim(b5)",
        "C5(b9)",
        "C6sus4",
        "Cadd9add9",
        "C9add9",
        "Csus2add9",
        "C6add13",
        "Caug(no5)",
        "Csus4(no3)",
    ] {
        assert!(parse(name).is_err(), "{name} should be refused");
    }
}

#[test]
fn no_chord_is_its_own_name() {
    assert_eq!(parse_or_none("N.C.").unwrap(), None);
    assert_eq!(parse_or_none("NC").unwrap(), None);
    assert!(parse_or_none("Am").unwrap().is_some());
    assert!(parse("N.C.").is_err());
}

/// Every canonical quality, on roots with every accidental and with and
/// without a slash bass, is written and read back to itself.
#[test]
fn every_quality_is_written_and_read_back_to_itself() {
    let roots: Vec<SpelledPitch> = "C F# Bb E Ab B# Cb"
        .split(' ')
        .map(|n| SpelledPitch::read(n).unwrap().0)
        .collect();
    let mut count = 0;
    for q in Quality::every() {
        for (i, root) in roots.iter().enumerate() {
            let bass = (i % 2 == 1)
                .then(|| roots[(i + 3) % roots.len()])
                .filter(|b| b != root);
            let s = Symbol::new(*root, q, bass);
            let text = s.to_string();
            let back = parse(&text).unwrap_or_else(|e| panic!("{text} ({q:?}): {e}"));
            assert_eq!(back, s, "{text}");
            count += 1;
        }
    }
    assert!(count > 10_000, "only {count} symbols");
}

#[test]
fn every_root_and_bass_round_trips() {
    let mut spelled = Vec::new();
    for letter in "CDEFGAB".chars() {
        for acc in -1..=1 {
            spelled.push(SpelledPitch::new(letter, acc).unwrap());
        }
    }
    for suffix in [
        "",
        "m7",
        "7b9#11",
        "7(b9,no5)",
        "dim7",
        "m7b5",
        "sus4",
        "6/9",
        "(b5)",
    ] {
        for root in &spelled {
            for bass in &spelled {
                let text = format!("{root}{suffix}/{bass}");
                let s = parse(&text).unwrap();
                let want = if bass == root {
                    format!("{root}{suffix}")
                } else {
                    text.clone()
                };
                assert_eq!(s.to_string(), want);
                assert_eq!(parse(&want).unwrap(), s);
            }
        }
    }
}

#[test]
fn keys_read_and_write() {
    for (text, tonic, mode, written) in [
        ("D minor", 2, Mode::Minor, "D minor"),
        ("Dm", 2, Mode::Minor, "D minor"),
        ("D", 2, Mode::Major, "D major"),
        ("Bb major", 10, Mode::Major, "Bb major"),
        ("F# dorian", 6, Mode::Dorian, "F# dorian"),
        (
            "A harmonic minor",
            9,
            Mode::HarmonicMinor,
            "A harmonic minor",
        ),
        ("E Phrygian", 4, Mode::Phrygian, "E phrygian"),
        ("Eb ionian", 3, Mode::Major, "Eb major"),
        ("C aeolian", 0, Mode::Minor, "C minor"),
    ] {
        let k = parse_key(text).unwrap();
        assert_eq!((k.tonic.pitch().value(), k.mode), (tonic, mode), "{text}");
        assert_eq!(k.to_string(), written);
        assert_eq!(parse_key(written).unwrap(), k);
    }
    for bad in ["", "H major", "D minr", "D m", "d minor", "D minor extra"] {
        assert!(parse_key(bad).is_err(), "{bad}");
    }
    for mode in Mode::ALL {
        for t in ["C", "F#", "Bb"] {
            let k = parse_key(&format!("{t} {}", mode.name())).unwrap();
            assert_eq!(k.mode, mode);
            assert_eq!(k.scale().len(), 7);
            assert!(k.scale().contains(k.tonic.pitch()));
        }
    }
    assert_eq!(
        names(parse_key("D major").unwrap().scale()),
        "C# D E F# G A B"
    );
    assert!(parse_key("F major").unwrap().uses_flats());
    assert!(parse_key("D minor").unwrap().uses_flats());
    assert!(parse_key("G dorian").unwrap().uses_flats());
    assert!(!parse_key("E minor").unwrap().uses_flats());
    assert!(!parse_key("D major").unwrap().uses_flats());
}

#[test]
fn the_context_carries_key_chord_and_their_tones_and_survives_the_wire() {
    let key: Key = "D minor".parse().unwrap();
    let chord = parse("A7b9/C#").unwrap();
    let c = HarmonyContext::new(Some(key), Some(&chord));
    assert_eq!(c.key(), Some((PitchClass::new(2).unwrap(), Mode::Minor)));
    assert_eq!(c.root(), PitchClass::new(9));
    assert_eq!(c.bass(), PitchClass::new(1));
    assert_eq!(c.scale(), key.scale());
    assert_eq!(c.chord_tones(), chord.tones());
    assert_eq!(HarmonyContext::from_bytes(c.to_bytes()), Some(c));

    let none = HarmonyContext::default();
    assert_eq!(none, HarmonyContext::NONE);
    assert_eq!((none.key(), none.root(), none.bass()), (None, None, None));
    assert!(none.scale().is_empty() && none.chord_tones().is_empty());
    assert_eq!(HarmonyContext::from_bytes(none.to_bytes()), Some(none));

    let root_position = HarmonyContext::new(None, Some(&parse("F").unwrap()));
    assert_eq!(root_position.bass(), root_position.root());
    assert_eq!(root_position.key(), None);

    // Bytes no context writes are refused, never read as something else.
    let mut b = c.to_bytes();
    b[7] = 0x10; // a thirteenth pitch class
    assert_eq!(HarmonyContext::from_bytes(b), None);
    let mut b = c.to_bytes();
    b[0] = 0x9f; // mode 9 does not exist
    assert_eq!(HarmonyContext::from_bytes(b), None);
    let mut b = none.to_bytes();
    b[4] = 1; // a scale without a key
    assert_eq!(HarmonyContext::from_bytes(b), None);
}
