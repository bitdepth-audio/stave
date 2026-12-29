//! Finding chords and the key in notes, off the audio thread.
//!
//! Chords: the span is cut into grid cells, each a pitch-class histogram
//! of the notes sounding in it (weighted by how long and how hard). A
//! match is the cosine between a histogram and a template's tones, plus a
//! small bonus when the template's root is the lowest note. A dynamic
//! programme picks the segmentation (runs of whole cells) whose segments
//! fit templates best, a segment's fit with one template being part the
//! sum of its cells' matches (so two chords do not join into one that
//! holds both) and part the match of all its notes at once (so an
//! arpeggio's cells, a note or two each, join into the chord they spell).
//! Each segment is then named by its whole histogram's best match.
//! A segment whose best match is weak, or barely ahead of a chord with
//! other tones, comes back [`Outcome::Unresolved`] with its candidates:
//! it is never filled in with a guess.
//!
//! The key: the notes' duration-weighted pitch-class profile correlated
//! with Krumhansl and Kessler's major and minor key profiles, with a small
//! pull towards the key whose tonic is the closing (and opening) bass.

use crate::chord::{parse, Symbol};
use crate::key::{Key, Mode};
use crate::pitch::{PitchClass, PitchSet, SpelledPitch};

/// A note as detection sees it: when it sounds, in beats, and its pitch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteSpan {
    pub start: f64,
    pub end: f64,
    /// MIDI key.
    pub key: u8,
    /// 0–1.
    pub velocity: f32,
}

/// The chords detection names: triads, sus and the five sevenths, the
/// "sevenths" vocabulary of chord-recognition evaluations.
pub const VOCABULARY: [&str; 12] = [
    "", "m", "dim", "aug", "sus2", "sus4", "7", "maj7", "m7", "m7b5", "dim7", "mmaj7",
];

/// A match below this is too weak to name.
pub const MIN_SCORE: f32 = 0.82;
/// A best match closer than this to a chord with different tones is
/// ambiguous.
pub const MIN_MARGIN: f32 = 0.03;
/// Added to a template whose root is the segment's lowest note.
const ROOT_BONUS: f32 = 0.04;
/// How much a segment's fit counts its cells one by one (which keeps two
/// chords from joining) against the whole run at once (which lets an
/// arpeggio's cells add up to the chord they spell).
const CELL_SHARE: f32 = 0.7;
/// Cost of starting a new segment, in cells of a perfect match.
const CHANGE_COST: f32 = 0.15;

/// How finely to look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// The cell, in beats: chords change only on its multiples.
    pub grid: f64,
    /// The longest segment, in cells.
    pub max_cells: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            grid: 1.0,
            max_cells: 16,
        }
    }
}

/// What a segment was found to be.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Chord {
        symbol: Symbol,
        /// The match, 0–1 (plus the root bonus).
        score: f32,
        /// How far ahead of the best chord with other tones.
        margin: f32,
    },
    /// No chord stands out; the best few, best first.
    Unresolved { candidates: Vec<(Symbol, f32)> },
    /// Nothing sounds.
    Silent,
}

/// A run of cells and what it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub outcome: Outcome,
}

struct Template {
    root: PitchClass,
    tones: PitchSet,
    quality: usize,
    norm: f32,
}

fn templates() -> Vec<Template> {
    let mut out = Vec::with_capacity(12 * VOCABULARY.len());
    for root in 0..12u8 {
        for (quality, suffix) in VOCABULARY.iter().enumerate() {
            let symbol = parse(&format!("C{suffix}")).expect("the vocabulary parses");
            let tones = symbol.tones().transpose(root as i8);
            out.push(Template {
                root: PitchClass::new(root).expect("0..12"),
                tones,
                quality,
                norm: (tones.len() as f32).sqrt(),
            });
        }
    }
    out
}

/// The notes of a cell, or of a run of them.
#[derive(Clone, Copy, Default)]
struct Cell {
    weight: [f32; 12],
    lowest: Option<u8>,
}

impl Cell {
    fn add(&mut self, other: &Cell) {
        for (w, x) in self.weight.iter_mut().zip(other.weight) {
            *w += x;
        }
        self.lowest = match (self.lowest, other.lowest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
}

fn cells(notes: &[NoteSpan], from: f64, to: f64, grid: f64) -> Vec<Cell> {
    let n = ((to - from) / grid).ceil().max(0.0) as usize;
    let mut cells = vec![Cell::default(); n];
    for note in notes {
        let (s, e) = (note.start.max(from), note.end.min(to));
        if e <= s {
            continue;
        }
        let first = ((s - from) / grid).floor() as usize;
        let last = (((e - from) / grid).ceil() as usize).min(n);
        for (i, cell) in cells.iter_mut().enumerate().take(last).skip(first) {
            let (cs, ce) = (from + i as f64 * grid, from + (i + 1) as f64 * grid);
            let overlap = (e.min(ce) - s.max(cs)) / grid;
            if overlap <= 1e-9 {
                continue;
            }
            let w = overlap as f32 * (0.5 + 0.5 * note.velocity.clamp(0.0, 1.0));
            cell.weight[usize::from(note.key % 12)] += w;
            cell.lowest = Some(cell.lowest.map_or(note.key, |l| l.min(note.key)));
        }
    }
    cells
}

struct Match {
    best: usize,
    score: f32,
    margin: f32,
    ranked: Vec<(usize, f32)>,
}

/// Template `tp`'s match with `run`, whose histogram's length is `norm`.
fn score(tp: &Template, run: &Cell, norm: f32) -> f32 {
    let inside: f32 = tp
        .tones
        .iter()
        .map(|p| run.weight[usize::from(p.value())])
        .sum();
    let bonus = if run.lowest.map(PitchClass::of_key) == Some(tp.root) {
        ROOT_BONUS
    } else {
        0.0
    };
    inside / (norm * tp.norm) + bonus
}

fn norm(run: &Cell) -> f32 {
    run.weight.iter().map(|w| w * w).sum::<f32>().sqrt()
}

fn best_match(t: &[Template], run: &Cell) -> Option<Match> {
    let n = norm(run);
    if n <= 1e-6 {
        return None;
    }
    let mut ranked: Vec<(usize, f32)> = t
        .iter()
        .enumerate()
        .map(|(i, tp)| (i, score(tp, run, n)))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (best, score) = ranked[0];
    // A chord on the same root whose tones hold or are held by the best
    // one (C under C7) is a reduction of it, not a rival reading.
    let b = &t[best];
    let nested = |x: &Template| {
        let both = x.tones.bits() & b.tones.bits();
        x.root == b.root && (both == x.tones.bits() || both == b.tones.bits())
    };
    let rival = ranked
        .iter()
        .find(|(i, _)| !nested(&t[*i]))
        .map_or(0.0, |r| r.1);
    Some(Match {
        best,
        score,
        margin: score - rival,
        ranked,
    })
}

/// The chords in `notes` between beats `from` and `to`. Roots are spelled
/// for `key` when given (flats in a flat key), else as lead sheets do.
pub fn chords(
    notes: &[NoteSpan],
    from: f64,
    to: f64,
    key: Option<Key>,
    opts: Options,
) -> Vec<Segment> {
    assert!(
        opts.grid > 0.0 && opts.max_cells > 0,
        "detection needs a grid and a segment length"
    );
    let t = templates();
    let cells = cells(notes, from, to, opts.grid);
    let n = cells.len();
    // best[j]: the best total for cells 0..j; start[j]: where its last segment starts.
    let mut best = vec![f32::NEG_INFINITY; n + 1];
    let mut start = vec![0usize; n + 1];
    best[0] = 0.0;
    // Each cell's match with each template; a segment's fit is the best
    // template's sum over its cells, so joining two chords costs the cells
    // the one template does not fit (an empty cell fits nothing and
    // costs nothing).
    let fits: Vec<Vec<f32>> = cells
        .iter()
        .map(|c| {
            let n = norm(c);
            t.iter()
                .map(|tp| {
                    if n <= 1e-6 {
                        0.0
                    } else {
                        score(tp, c, n).min(1.0)
                    }
                })
                .collect()
        })
        .collect();
    let mut sums = vec![0f32; t.len()];
    for j in 1..=n {
        sums.iter_mut().for_each(|x| *x = 0.0);
        let mut run = Cell::default();
        for i in (j.saturating_sub(opts.max_cells)..j).rev() {
            run.add(&cells[i]);
            let whole = norm(&run);
            let len = (j - i) as f32;
            let mut fit = 0f32;
            for ((x, f), tp) in sums.iter_mut().zip(&fits[i]).zip(&t) {
                *x += f;
                let joint = if whole <= 1e-6 {
                    0.0
                } else {
                    score(tp, &run, whole).min(1.0)
                };
                fit = fit.max(CELL_SHARE * *x + (1.0 - CELL_SHARE) * len * joint);
            }
            let total = best[i] + fit - CHANGE_COST;
            if total > best[j] {
                best[j] = total;
                start[j] = i;
            }
        }
    }
    let mut bounds = Vec::new();
    let mut j = n;
    while j > 0 {
        bounds.push((start[j], j));
        j = start[j];
    }
    bounds.reverse();
    let flats = key.map(Key::uses_flats);
    let spell = |p: PitchClass| match flats {
        Some(f) => SpelledPitch::spell(p, f),
        None => SpelledPitch::lead_sheet(p),
    };
    let symbol = |i: usize, lowest: Option<u8>| {
        let tp = &t[i];
        let root = spell(tp.root);
        let mut s =
            parse(&format!("{root}{}", VOCABULARY[tp.quality])).expect("the vocabulary parses");
        let bass = lowest.map(PitchClass::of_key);
        if let Some(b) = bass.filter(|b| *b != tp.root && tp.tones.contains(*b)) {
            s.bass = Some(spell(b));
        }
        s
    };
    let mut out: Vec<Segment> = Vec::new();
    for (i, j) in bounds {
        let mut run = Cell::default();
        cells[i..j].iter().for_each(|c| run.add(c));
        let lowest = run.lowest;
        let outcome = match best_match(&t, &run) {
            None => Outcome::Silent,
            Some(m) if m.score >= MIN_SCORE && m.margin >= MIN_MARGIN => Outcome::Chord {
                symbol: symbol(m.best, lowest),
                score: m.score,
                margin: m.margin,
            },
            Some(m) => {
                // The best four chords with different tones.
                let mut seen: Vec<PitchSet> = Vec::new();
                let mut candidates = Vec::new();
                for &(i, score) in &m.ranked {
                    if candidates.len() == 4 {
                        break;
                    }
                    if !seen.contains(&t[i].tones) {
                        seen.push(t[i].tones);
                        candidates.push((symbol(i, lowest), score));
                    }
                }
                Outcome::Unresolved { candidates }
            }
        };
        let (s, e) = (
            from + i as f64 * opts.grid,
            (from + j as f64 * opts.grid).min(to),
        );
        // A run the segment length split joins its neighbour.
        if let Some(last) = out.last_mut() {
            let same = match (&last.outcome, &outcome) {
                (Outcome::Chord { symbol: a, .. }, Outcome::Chord { symbol: b, .. }) => a == b,
                (Outcome::Silent, Outcome::Silent) => true,
                _ => false,
            };
            if same {
                last.end = e;
                continue;
            }
        }
        out.push(Segment {
            start: s,
            end: e,
            outcome,
        });
    }
    out
}

/// Krumhansl and Kessler's probe-tone ratings, tonic first.
const MAJOR_PROFILE: [f32; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR_PROFILE: [f32; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// Added to a key whose tonic is the bass where the notes end, and where
/// they begin: music mostly closes, and often opens, on its tonic, which
/// pulls a ii–V–I away from the dominant's key and a major song away from
/// its relative minor.
const CLOSING_BASS: f32 = 0.08;
const OPENING_BASS: f32 = 0.04;

/// A key closer than this to the runner-up is not named.
pub const KEY_MARGIN: f32 = 0.02;

/// The key detection found, if one stands out, and the ranking.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyGuess {
    pub key: Option<Key>,
    /// Every major and minor key with its correlation, best first.
    pub ranked: Vec<(Key, f32)>,
}

fn pearson(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    let (ma, mb) = (a.iter().sum::<f32>() / 12.0, b.iter().sum::<f32>() / 12.0);
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        let (x, y) = (a[i] - ma, b[i] - mb);
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da <= 0.0 || db <= 0.0 {
        0.0
    } else {
        num / (da * db).sqrt()
    }
}

/// The tonic written the way the key is usually named: Eb major, C# minor.
fn tonic(p: PitchClass, mode: Mode) -> SpelledPitch {
    let flats = match mode {
        Mode::Major => matches!(p.value(), 1 | 3 | 8 | 10),
        _ => matches!(p.value(), 3 | 10),
    };
    SpelledPitch::spell(p, flats)
}

/// The major or minor key of `notes`.
pub fn key(notes: &[NoteSpan]) -> KeyGuess {
    let mut profile = [0f32; 12];
    for n in notes {
        let len = (n.end - n.start).max(0.0) as f32;
        profile[usize::from(n.key % 12)] += len * (0.5 + 0.5 * n.velocity.clamp(0.0, 1.0));
    }
    // The lowest note sounding at the first and at the last onset.
    let bass_at = |t: f64| {
        notes
            .iter()
            .filter(|n| n.start <= t && t < n.end.max(n.start + 1e-9))
            .map(|n| n.key)
            .min()
            .map(PitchClass::of_key)
    };
    let first = notes.iter().map(|n| n.start).fold(f64::INFINITY, f64::min);
    let last = notes
        .iter()
        .map(|n| n.start)
        .fold(f64::NEG_INFINITY, f64::max);
    let (opening, closing) = (bass_at(first), bass_at(last));
    let mut ranked = Vec::with_capacity(24);
    if profile.iter().any(|w| *w > 0.0) {
        for t in 0..12u8 {
            let p = PitchClass::new(t).expect("0..12");
            for (mode, prof) in [(Mode::Major, &MAJOR_PROFILE), (Mode::Minor, &MINOR_PROFILE)] {
                let mut rotated = [0f32; 12];
                for (i, r) in rotated.iter_mut().enumerate() {
                    *r = prof[(i + 12 - usize::from(t)) % 12];
                }
                let cue = if closing == Some(p) {
                    CLOSING_BASS
                } else {
                    0.0
                } + if opening == Some(p) {
                    OPENING_BASS
                } else {
                    0.0
                };
                ranked.push((
                    Key::new(tonic(p, mode), mode),
                    pearson(&profile, &rotated) + cue,
                ));
            }
        }
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    let key = match ranked.as_slice() {
        [(k, a), (_, b), ..] if a - b >= KEY_MARGIN => Some(*k),
        _ => None,
    };
    KeyGuess { key, ranked }
}
