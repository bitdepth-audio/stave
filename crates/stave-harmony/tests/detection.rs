//! Chord and key detection measured on a labelled set: the hand-labelled
//! progressions in `fixtures/progressions.txt`, each voiced eight ways by
//! a seeded generator. Three ways are clean (block chords, inversions,
//! spread voicings); five are hard (a melody with passing tones,
//! arpeggios, Alberti figures, arpeggios with neighbour tones, bass and
//! comping). Accuracy is per beat: the share of labelled beats where
//! detection names the labelled chord. A beat left unresolved counts as
//! missed; a beat named wrongly is counted apart, and kept rare.
//!
//! The bars (approved on the thread): clean ≥ 98 %, hard ≥ 90 %, key
//! ≥ 90 %. `cargo test -p stave-harmony --test detection -- --nocapture`
//! prints the measured numbers; with `DETECT_DEBUG=1` it also lists each
//! unresolved beat and each missed key with its candidates.

use stave_harmony::detect::{self, NoteSpan, Options, Outcome};
use stave_harmony::{parse, parse_key, Key, PitchClass, Symbol, Triad};

struct Progression {
    key: Option<Key>,
    chords: Vec<(Symbol, f64)>,
}

fn progressions() -> Vec<Progression> {
    include_str!("fixtures/progressions.txt")
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (key, chords) = l.split_once('|').expect("KEY | CHORDS");
            let key = match key.trim() {
                "-" => None,
                k => Some(parse_key(k).unwrap_or_else(|e| panic!("{k}: {e}"))),
            };
            let chords = chords
                .split_whitespace()
                .map(|c| {
                    let (name, beats) = c.split_once(':').unwrap_or((c, "4"));
                    let s = parse(name).unwrap_or_else(|e| panic!("{name}: {e}"));
                    let suffix = &name[s.root.to_string().len()..];
                    assert!(
                        detect::VOCABULARY.contains(&suffix),
                        "{name} is outside the vocabulary"
                    );
                    (s, beats.parse().unwrap())
                })
                .collect();
            Progression { key, chords }
        })
        .collect()
}

/// xorshift64*: the same voicings on every run and every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn velocity(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * (self.below(1000) as f32 / 1000.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    Block,
    Inversion,
    Spread,
    Passing,
    Arpeggio,
    Alberti,
    BrokenNeighbour,
    Comping,
}

const CLEAN: [Style; 3] = [Style::Block, Style::Inversion, Style::Spread];
const HARD: [Style; 5] = [
    Style::Passing,
    Style::Arpeggio,
    Style::Alberti,
    Style::BrokenNeighbour,
    Style::Comping,
];

/// The chord's intervals above its root, lowest first.
fn intervals(s: &Symbol) -> Vec<u8> {
    let root = s.root.pitch();
    let mut v: Vec<u8> = s.tones().iter().map(|p| p.above(root)).collect();
    v.sort_unstable();
    v
}

/// A tone next to chord tone `key` that is not in the chord: the next
/// note of the key's scale up (or a whole step with no key).
fn neighbour(key: u8, s: &Symbol, scale: Option<Key>) -> u8 {
    let tones = s.tones();
    for step in 1..=3u8 {
        let k = key + step;
        let pc = PitchClass::of_key(k);
        let in_scale = scale.is_none_or(|sc| sc.scale().contains(pc));
        if in_scale && !tones.contains(pc) {
            return k;
        }
    }
    key + 2
}

fn voice(
    style: Style,
    s: &Symbol,
    start: f64,
    len: f64,
    key: Option<Key>,
    rng: &mut Rng,
) -> Vec<NoteSpan> {
    let root = s.root.pitch().value();
    let iv = intervals(s);
    let n = iv.len();
    let note = |k: u8, a: f64, b: f64, v: f32| NoteSpan {
        start: a,
        end: b,
        key: k,
        velocity: v,
    };
    let close = |base: u8| iv.iter().map(|i| base + i).collect::<Vec<u8>>();
    let chord_base = 55 + (root + 12 - 7) % 12; // root between G3 and F#4
    let bass = 36 + root;
    let end = start + len;
    let mut out = Vec::new();
    match style {
        Style::Block => {
            out.push(note(bass, start, end, rng.velocity(0.6, 0.9)));
            for k in close(chord_base) {
                out.push(note(k, start, end, rng.velocity(0.6, 0.9)));
            }
        }
        Style::Inversion => {
            let mut v = close(chord_base);
            for _ in 0..rng.below(n) {
                let low = v.remove(0);
                v.push(low + 12);
            }
            for k in v {
                out.push(note(k, start, end, rng.velocity(0.6, 0.9)));
            }
        }
        Style::Spread => {
            out.push(note(bass, start, end, rng.velocity(0.6, 0.9)));
            for i in &iv {
                let octave = 48 + 12 * rng.below(3) as u8;
                out.push(note(
                    octave + (root + i) % 12,
                    start,
                    end,
                    rng.velocity(0.5, 0.9),
                ));
            }
            // A doubled root or fifth.
            let double = if n > 2 && rng.below(2) == 0 { iv[2] } else { 0 };
            out.push(note(
                60 + (root + double) % 12,
                start,
                end,
                rng.velocity(0.5, 0.8),
            ));
        }
        Style::Passing => {
            out.push(note(bass, start, end, rng.velocity(0.6, 0.9)));
            for k in close(chord_base) {
                out.push(note(k, start, end, rng.velocity(0.5, 0.7)));
            }
            // A melody above: chord tones on the beats, steps between.
            let top: Vec<u8> = close(chord_base + 12);
            let mut t = start;
            while t < end - 1e-9 {
                let on_beat = ((t - start) * 2.0).round() as i64 % 2 == 0;
                let tone = top[rng.below(n)];
                let k = if on_beat {
                    tone
                } else {
                    neighbour(tone, s, key)
                };
                out.push(note(k, t, t + 0.5, rng.velocity(0.6, 0.9)));
                t += 0.5;
            }
        }
        Style::Arpeggio | Style::BrokenNeighbour => {
            let mut seq = close(48 + root);
            seq.extend(close(60 + root));
            let mut t = start;
            let mut i = 0;
            while t < end - 1e-9 {
                let k = seq[i % seq.len()];
                if style == Style::BrokenNeighbour && i % 3 == 2 {
                    // An unaccented neighbour, half as long, on every third note (so
                    // it falls on each chord tone in turn).
                    out.push(note(
                        neighbour(k, s, key),
                        t,
                        t + 0.25,
                        rng.velocity(0.5, 0.7),
                    ));
                    out.push(note(k, t + 0.25, t + 0.5, rng.velocity(0.6, 0.8)));
                } else {
                    out.push(note(k, t, t + 0.5, rng.velocity(0.6, 0.9)));
                }
                t += 0.5;
                i += 1;
            }
        }
        Style::Alberti => {
            let v = close(chord_base);
            out.push(note(
                bass,
                start,
                (start + 1.0).min(end),
                rng.velocity(0.6, 0.8),
            ));
            let mut pattern = vec![0, n - 1];
            for m in 1..n - 1 {
                pattern.extend([m, n - 1]);
            }
            let mut t = start;
            let mut i = 0;
            while t < end - 1e-9 {
                out.push(note(
                    v[pattern[i % pattern.len()]],
                    t,
                    t + 0.25,
                    rng.velocity(0.5, 0.8),
                ));
                t += 0.25;
                i += 1;
            }
        }
        Style::Comping => {
            let fifth = if n > 2 { iv[2] } else { iv[n - 1] };
            let mut t = start;
            let mut beat = 0;
            while t < end - 1e-9 {
                if beat % 2 == 0 {
                    let k = if beat % 4 == 0 { bass } else { bass + fifth };
                    out.push(note(k, t, t + 1.0, rng.velocity(0.7, 0.9)));
                }
                for k in close(chord_base) {
                    out.push(note(k, t + 0.5, t + 0.75, rng.velocity(0.5, 0.8)));
                }
                t += 1.0;
                beat += 1;
            }
        }
    }
    out
}

/// Whether detection named the labelled chord: the same tones, and the
/// same root unless the chord is symmetric (aug and dim7 have no one
/// root; sus2 is a sus4 on its fifth), where any root is the chord.
fn same(found: &Symbol, label: &Symbol) -> bool {
    let symmetric = matches!(
        label.quality.triad(),
        Triad::Augmented | Triad::Sus2 | Triad::Sus4
    ) || label.quality.seventh() == Some(stave_harmony::Seventh::Diminished);
    let tones = |s: &Symbol| {
        let mut x = *s;
        x.bass = None;
        x.tones()
    };
    tones(found) == tones(label) && (symmetric || found.root.pitch() == label.root.pitch())
}

/// Whether `found` is `label` with tones left out, on the same root.
fn reduces(found: &Symbol, label: &Symbol) -> bool {
    let (f, l) = (
        found.quality.intervals().bits(),
        label.quality.intervals().bits(),
    );
    found.root.pitch() == label.root.pitch() && f & l == f
}

#[derive(Default)]
struct Tally {
    beats: usize,
    right: usize,
    unresolved: usize,
    /// The labelled chord's root with fewer of its tones (C for C7).
    reduced: usize,
    wrong: Vec<String>,
}

impl Tally {
    fn rate(&self, n: usize) -> f64 {
        n as f64 / self.beats as f64 * 100.0
    }
}

fn measure(styles: &[Style]) -> (Tally, usize, usize) {
    let mut tally = Tally::default();
    let (mut keys, mut keys_right) = (0, 0);
    for (pi, p) in progressions().iter().enumerate() {
        for &style in styles {
            let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ ((pi as u64) << 8 | style as u64));
            let mut notes = Vec::new();
            let mut labels = Vec::new();
            let mut t = 0.0;
            for (s, len) in &p.chords {
                notes.extend(voice(style, s, t, *len, p.key, &mut rng));
                for _ in 0..*len as usize {
                    labels.push(*s);
                }
                t += len;
            }
            let guess = detect::key(&notes);
            if let Some(k) = p.key {
                keys += 1;
                let right = guess
                    .key
                    .is_some_and(|g| g.tonic.pitch() == k.tonic.pitch() && g.mode == k.mode);
                keys_right += usize::from(right);
                if !right && std::env::var_os("DETECT_DEBUG").is_some() {
                    let top: Vec<String> = guess
                        .ranked
                        .iter()
                        .take(3)
                        .map(|(k, r)| format!("{k} {r:.3}"))
                        .collect();
                    println!("K {style:?} #{pi} {k}: {}", top.join(", "));
                }
            }
            let segments = detect::chords(&notes, 0.0, t, guess.key, Options::default());
            for (beat, label) in labels.iter().enumerate() {
                let mid = beat as f64 + 0.5;
                let seg = segments
                    .iter()
                    .find(|s| s.start <= mid && mid < s.end)
                    .expect("every beat is covered");
                tally.beats += 1;
                match &seg.outcome {
                    Outcome::Chord { symbol, .. } if same(symbol, label) => tally.right += 1,
                    Outcome::Chord { symbol, .. } if reduces(symbol, label) => tally.reduced += 1,
                    Outcome::Chord { symbol, .. } => tally.wrong.push(format!(
                        "{style:?} #{pi} beat {beat}: {label} heard as {symbol}"
                    )),
                    Outcome::Unresolved { candidates } => {
                        tally.unresolved += 1;
                        if std::env::var_os("DETECT_DEBUG").is_some() {
                            let c: Vec<String> = candidates
                                .iter()
                                .map(|(s, x)| format!("{s} {x:.3}"))
                                .collect();
                            println!(
                                "U {style:?} #{pi} beat {beat} [{}..{}]: {label}: {}",
                                seg.start,
                                seg.end,
                                c.join(", ")
                            );
                        }
                    }
                    Outcome::Silent => tally.unresolved += 1,
                }
            }
        }
    }
    (tally, keys, keys_right)
}

fn report(name: &str, t: &Tally) {
    println!(
        "{name}: {} beats, {:.1}% right, {:.1}% unresolved, {:.1}% reduced, {:.1}% wrong",
        t.beats,
        t.rate(t.right),
        t.rate(t.unresolved),
        t.rate(t.reduced),
        t.rate(t.wrong.len())
    );
    for w in t.wrong.iter().take(12) {
        println!("  {w}");
    }
}

#[test]
fn the_labelled_set_has_the_promised_size() {
    let p = progressions();
    assert!(p.len() >= 60, "{} progressions", p.len());
    let chords: usize = p.iter().map(|p| p.chords.len()).sum();
    let voicings = chords * (CLEAN.len() + HARD.len());
    assert!(voicings >= 2000, "{voicings} voicings");
    println!(
        "{} progressions, {chords} chords, {voicings} voicings",
        p.len()
    );
}

#[test]
fn clean_chords_are_named_at_least_98_percent_of_the_time() {
    let (t, keys, right) = measure(&CLEAN);
    report("clean", &t);
    println!("key (clean): {right}/{keys}");
    assert!(
        t.rate(t.right) >= 98.0,
        "clean accuracy {:.1}%",
        t.rate(t.right)
    );
    assert!(
        t.rate(t.wrong.len()) <= 1.0,
        "clean wrong {:.1}%",
        t.rate(t.wrong.len())
    );
}

#[test]
fn passing_tones_and_arpeggios_are_named_at_least_90_percent_of_the_time() {
    let (t, keys, right) = measure(&HARD);
    report("hard", &t);
    println!("key (hard): {right}/{keys}");
    assert!(
        t.rate(t.right) >= 90.0,
        "hard accuracy {:.1}%",
        t.rate(t.right)
    );
    assert!(
        t.rate(t.wrong.len()) <= 5.0,
        "hard wrong {:.1}%",
        t.rate(t.wrong.len())
    );
}

#[test]
fn the_key_is_found_at_least_90_percent_of_the_time() {
    let all: Vec<Style> = CLEAN.iter().chain(&HARD).copied().collect();
    let (_, keys, right) = measure(&all);
    let rate = right as f64 / keys as f64 * 100.0;
    println!("key: {right}/{keys} = {rate:.1}%");
    assert!(rate >= 90.0, "key accuracy {rate:.1}%");
}

#[test]
fn silence_is_silent_and_a_lone_note_is_not_a_chord() {
    let segs = detect::chords(&[], 0.0, 8.0, None, Options::default());
    assert!(segs.iter().all(|s| s.outcome == Outcome::Silent));
    let one = [NoteSpan {
        start: 0.0,
        end: 4.0,
        key: 60,
        velocity: 0.8,
    }];
    let segs = detect::chords(&one, 0.0, 4.0, None, Options::default());
    assert!(
        matches!(segs[0].outcome, Outcome::Unresolved { ref candidates } if !candidates.is_empty())
    );
    assert_eq!(detect::key(&[]).key, None);
}

#[test]
fn a_cluster_is_left_unresolved_rather_than_guessed() {
    // C, C#, D, D#: no chord in the vocabulary fits.
    let notes: Vec<NoteSpan> = (60..64)
        .map(|k| NoteSpan {
            start: 0.0,
            end: 4.0,
            key: k,
            velocity: 0.8,
        })
        .collect();
    let segs = detect::chords(&notes, 0.0, 4.0, None, Options::default());
    assert_eq!(segs.len(), 1);
    assert!(
        matches!(segs[0].outcome, Outcome::Unresolved { .. }),
        "{:?}",
        segs[0].outcome
    );
}

#[test]
fn an_inversion_is_named_with_its_bass_and_spelled_for_the_key() {
    // Bb/D in F major: D F Bb.
    let notes: Vec<NoteSpan> = [50, 53, 58]
        .iter()
        .map(|&k| NoteSpan {
            start: 0.0,
            end: 4.0,
            key: k,
            velocity: 0.8,
        })
        .collect();
    let segs = detect::chords(
        &notes,
        0.0,
        4.0,
        Some(parse_key("F major").unwrap()),
        Options::default(),
    );
    match &segs[0].outcome {
        Outcome::Chord { symbol, .. } => assert_eq!(symbol.to_string(), "Bb/D"),
        o => panic!("{o:?}"),
    }
    let segs = detect::chords(
        &notes,
        0.0,
        4.0,
        Some(parse_key("B major").unwrap()),
        Options::default(),
    );
    match &segs[0].outcome {
        Outcome::Chord { symbol, .. } => assert_eq!(symbol.to_string(), "A#/D"),
        o => panic!("{o:?}"),
    }
}
