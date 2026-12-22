//! The `sketch` shorthand: a song idea in a few lines, and the notes it
//! stands for. Nothing here talks to Bloom; an error names its line.
//!
//! ```text
//! tempo 96
//! Keys = Anvil
//! Keys chords Am7 Fmaj7 Cmaj7 G7
//! Bass bass A1 F1 C2 G1
//! Drums C1 X.....x.X.......
//! ```

use serde_json::{json, Value};

use crate::notes;

/// Beats in a bar: a sketch is in 4/4.
pub const BAR: f64 = 4.0;
/// Most notes in one sketch: Bloom's script memory (25,000 items) holds
/// this many and the script's own work.
pub const MAX_NOTES: usize = 3000;

/// Chords and bass stop this long before their bar ends, so a repeated
/// note is struck again.
const GAP: f64 = 0.1;
const CHORD_VELOCITY: f64 = 0.8;
const BASS_VELOCITY: f64 = 0.85;
const LOUD: f64 = 1.0;
const SOFT: f64 = 0.6;
/// The octave of a chord's root.
const CHORD_OCTAVE: i32 = 3;

#[derive(Debug, PartialEq)]
pub struct Sketch {
    pub tempo: Option<f64>,
    /// In the order they are first named.
    pub tracks: Vec<Part>,
}

/// One track's music.
#[derive(Debug, Default, PartialEq)]
pub struct Part {
    pub name: String,
    /// `Name = Plugin`.
    pub instrument: Option<String>,
    pub bars: usize,
    pub notes: Vec<Hit>,
    /// Which kinds of line it has had (`chords`, `bass`, a drum's key).
    seen: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub beat: f64,
    pub length: f64,
    pub key: u8,
    pub velocity: f64,
}

impl Part {
    pub fn beats(&self) -> f64 {
        self.bars as f64 * BAR
    }

    /// The notes as Bloom's scripts take them.
    pub fn wire(&self) -> Value {
        self.notes
            .iter()
            .map(|n| json!({ "beat": n.beat, "length": n.length, "key": n.key, "velocity": n.velocity }))
            .collect()
    }

    fn hold(&mut self, bar: usize, key: u8, velocity: f64) {
        self.notes.push(Hit {
            beat: bar as f64 * BAR,
            length: BAR - GAP,
            key,
            velocity,
        });
    }
}

/// Semitones above the root. Case matters: `M7` is major, `m7` minor.
fn quality(q: &str) -> Option<&'static [i32]> {
    Some(match q {
        "" | "maj" | "M" => &[0, 4, 7],
        "m" | "min" | "-" => &[0, 3, 7],
        "5" => &[0, 7],
        "dim" | "o" => &[0, 3, 6],
        "dim7" | "o7" => &[0, 3, 6, 9],
        "m7b5" | "ø" => &[0, 3, 6, 10],
        "aug" | "+" => &[0, 4, 8],
        "sus2" => &[0, 2, 7],
        "sus4" | "sus" => &[0, 5, 7],
        "7sus4" => &[0, 5, 7, 10],
        "6" | "maj6" => &[0, 4, 7, 9],
        "m6" | "min6" => &[0, 3, 7, 9],
        "7" => &[0, 4, 7, 10],
        "maj7" | "M7" => &[0, 4, 7, 11],
        "m7" | "min7" | "-7" => &[0, 3, 7, 10],
        "mM7" | "mmaj7" => &[0, 3, 7, 11],
        "add9" => &[0, 4, 7, 14],
        "madd9" => &[0, 3, 7, 14],
        "9" => &[0, 4, 7, 10, 14],
        "maj9" | "M9" => &[0, 4, 7, 11, 14],
        "m9" | "min9" => &[0, 3, 7, 10, 14],
        "11" => &[0, 4, 7, 10, 14, 17],
        "m11" | "min11" => &[0, 3, 7, 10, 14, 17],
        "13" => &[0, 4, 7, 10, 14, 21],
        _ => return None,
    })
}

/// A chord's keys, its root in octave 3.
fn chord(s: &str) -> Result<Vec<u8>, String> {
    let bad = || {
        format!("unknown chord `{s}` (a root A-G with # or b, then maj, m, 7, maj7, m7, dim, aug, sus2, sus4, 6, 9, add9…; no slash chords)")
    };
    let mut rest = s.char_indices().skip(1).peekable();
    if !s.starts_with(|c| matches!(c, 'A'..='G')) {
        return Err(bad());
    }
    let split = match rest.peek() {
        Some(&(i, '#' | 'b')) => i + 1,
        Some(&(i, _)) => i,
        None => s.len(),
    };
    let intervals = quality(&s[split..]).ok_or_else(bad)?;
    let root = i32::from(notes::key(&format!("{}{CHORD_OCTAVE}", &s[..split]))?);
    intervals
        .iter()
        .map(|i| u8::try_from(root + i).map_err(|_| bad()))
        .collect()
}

/// A line's track name (`"in quotes"` when it has spaces) and the rest.
fn named(line: &str) -> Result<(&str, &str), String> {
    if let Some(quoted) = line.strip_prefix('"') {
        let (name, rest) = quoted
            .split_once('"')
            .ok_or("the track name's closing \" is missing")?;
        if name.trim().is_empty() {
            return Err("the track name is empty".into());
        }
        return Ok((name.trim(), rest.trim()));
    }
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    Ok((name, rest.trim()))
}

/// Read a sketch; the error is ready to show.
pub fn parse(text: &str) -> Result<Sketch, String> {
    let mut sketch = Sketch {
        tempo: None,
        tracks: Vec::new(),
    };
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            read(&mut sketch, line).map_err(|e| format!("line {}: {e}", i + 1))?;
        }
    }
    if sketch.tracks.is_empty() {
        return Err("the sketch has no music (like `Keys chords Am7 F C G`)".into());
    }
    if let Some(t) = sketch.tracks.iter().find(|t| t.bars == 0) {
        return Err(format!(
            "`{} = …` picks an instrument but the sketch has no music for {}",
            t.name, t.name
        ));
    }
    if let Some(t) = sketch.tracks.iter().find(|t| t.notes.is_empty()) {
        return Err(format!("{} has only rests", t.name));
    }
    let count: usize = sketch.tracks.iter().map(|t| t.notes.len()).sum();
    if count > MAX_NOTES {
        return Err(format!("the sketch is too long: {count} notes, and one call takes {MAX_NOTES}; send fewer tracks at a time"));
    }
    Ok(sketch)
}

fn read(sketch: &mut Sketch, line: &str) -> Result<(), String> {
    let (name, rest) = named(line)?;
    if name == "tempo" && !line.starts_with('"') {
        let bpm = rest.parse::<f64>().ok();
        let bpm = bpm.filter(|b| (20.0..=999.0).contains(b));
        let bpm = bpm.ok_or("tempo needs a number from 20 to 999")?;
        if sketch.tempo.replace(bpm).is_some() {
            return Err("tempo is given twice".into());
        }
        return Ok(());
    }
    let (what, music) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let music = music.trim();
    if what.is_empty() || music.is_empty() {
        return Err(format!("`{line}` needs a part and its music: `Keys chords Am7 F`, `Bass bass A1 F1`, `Drums C1 X...x...` or `Keys = Plugin`"));
    }
    let part = match sketch
        .tracks
        .iter()
        .position(|t| t.name.eq_ignore_ascii_case(name))
    {
        Some(i) => &mut sketch.tracks[i],
        None => {
            sketch.tracks.push(Part {
                name: name.into(),
                ..Part::default()
            });
            sketch.tracks.last_mut().expect("just pushed")
        }
    };
    if what == "=" {
        if part.instrument.replace(music.into()).is_some() {
            return Err(format!("{name}'s instrument is given twice"));
        }
        return Ok(());
    }
    let drum = match what {
        "chords" | "bass" => None,
        _ => Some(notes::key(what).map_err(|_| {
            format!("unknown part `{what}`: it is chords, bass, = or a drum's note (like C1)")
        })?),
    };
    let kind = drum.map_or_else(|| what.to_string(), notes::name);
    if part.seen.contains(&kind) {
        return Err(format!("{name} {kind} is given twice"));
    }
    part.seen.push(kind);
    let bars = match drum {
        Some(key) => steps(part, key, music)?,
        None => {
            // One entry a bar; `-` rests, and a `|` between bars is only for the eye.
            let entries: Vec<&str> = music.split_whitespace().filter(|e| *e != "|").collect();
            for (bar, entry) in entries.iter().enumerate().filter(|(_, e)| **e != "-") {
                if what == "bass" {
                    part.hold(bar, notes::key(entry)?, BASS_VELOCITY);
                } else {
                    for key in chord(entry)? {
                        part.hold(bar, key, CHORD_VELOCITY);
                    }
                }
            }
            entries.len()
        }
    };
    if bars == 0 {
        return Err(format!("{name} {what} has no music"));
    }
    part.bars = part.bars.max(bars);
    Ok(())
}

/// A drum's steps: 16 a bar, or 8 in all for one bar of eighths. Returns its bars.
fn steps(part: &mut Part, key: u8, music: &str) -> Result<usize, String> {
    let hits: Vec<char> = music
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '|')
        .collect();
    if let Some(c) = hits.iter().find(|c| !matches!(c, 'X' | 'x' | '.')) {
        return Err(format!(
            "`{c}` is not a drum step: X is loud, x soft and . a rest"
        ));
    }
    let step = match hits.len() {
        8 => 0.5,
        n if n % 16 == 0 => 0.25,
        n => {
            return Err(format!(
                "{n} drum steps: a bar is 16 (or 8 for one bar of eighths)"
            ))
        }
    };
    for (i, c) in hits.iter().enumerate().filter(|(_, c)| **c != '.') {
        part.notes.push(Hit {
            beat: i as f64 * step,
            length: step,
            key,
            velocity: if *c == 'X' { LOUD } else { SOFT },
        });
    }
    Ok((hits.len() as f64 * step / BAR) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(chord: &str) -> Vec<u8> {
        parse(&format!("Keys chords {chord}")).unwrap().tracks[0]
            .notes
            .iter()
            .map(|n| n.key)
            .collect()
    }

    fn error(text: &str) -> String {
        parse(text).unwrap_err()
    }

    #[test]
    fn a_sketch_becomes_tracks_in_order_with_their_notes() {
        let s = parse(
            "# an idea\ntempo 96\nKeys = Apple DLS\n\nKeys chords Am7 | Fmaj7\nBass bass A1 -\nDrums C1 X.....x.X.......\nDrums D1 ....X.......X...\n",
        )
        .unwrap();
        assert_eq!(s.tempo, Some(96.0));
        let names: Vec<&str> = s.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Keys", "Bass", "Drums"]);
        let (keys, bass, drums) = (&s.tracks[0], &s.tracks[1], &s.tracks[2]);
        assert_eq!(keys.instrument.as_deref(), Some("Apple DLS"));
        assert_eq!((keys.bars, keys.beats(), keys.notes.len()), (2, 8.0, 8));
        assert_eq!((keys.notes[4].beat, keys.notes[4].key), (4.0, 65));
        assert_eq!((bass.bars, bass.notes.len(), bass.notes[0].key), (2, 1, 45));
        let hits: Vec<(f64, u8, f64)> = drums
            .notes
            .iter()
            .map(|n| (n.beat, n.key, n.velocity))
            .collect();
        assert_eq!(
            hits,
            [
                (0.0, 36, LOUD),
                (1.5, 36, SOFT),
                (2.0, 36, LOUD),
                (1.0, 38, LOUD),
                (3.0, 38, LOUD)
            ]
        );
    }

    #[test]
    fn chord_names_are_case_sensitive() {
        assert_eq!(keys("CM7"), [60, 64, 67, 71]);
        assert_eq!(keys("Cmaj7"), keys("CM7"));
        assert_eq!(keys("Cm7"), [60, 63, 67, 70]);
        assert_eq!(keys("Bbm"), [70, 73, 77]);
        assert_eq!(keys("F#"), [66, 70, 73]);
        assert_eq!(keys("C5"), [60, 67]);
    }

    #[test]
    fn eight_steps_are_one_bar_of_eighths_and_bars_are_sixteen() {
        let s = parse("Drums C1 X....X..").unwrap();
        assert_eq!(s.tracks[0].bars, 1);
        assert_eq!(s.tracks[0].notes[1].beat, 2.5);
        let two = format!("Drums C1 {}|{}", "X...".repeat(4), "x...".repeat(4));
        assert_eq!(parse(&two).unwrap().tracks[0].bars, 2);
        assert!(error("Drums C1 X...X").contains("5 drum steps"));
        assert!(error("Drums C1 X...X...X...X...X...X...").contains("24 drum steps"));
    }

    #[test]
    fn names_may_be_quoted_and_match_whatever_their_case() {
        let s = parse("\"Lead Synth\" bass A1\n\"lead synth\" chords Am").unwrap();
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(
            (s.tracks[0].name.as_str(), s.tracks[0].bars),
            ("Lead Synth", 1)
        );
        assert!(error("\"Lead bass A1").contains("closing"));
    }

    #[test]
    fn an_error_names_its_line_and_what_is_wrong() {
        for (text, wants) in [
            (
                "Keys chords Am7\nKeys2 chords Hm7",
                "line 2: unknown chord `Hm7`",
            ),
            ("Keys chords C/E", "line 1: unknown chord `C/E`"),
            ("Keys chords é", "line 1: unknown chord"),
            ("Bass bass A1 Q9", "line 1: `Q9` is not a note"),
            (
                "Drums C1 X..o............",
                "line 1: `o` is not a drum step",
            ),
            ("\n\nKeys chords", "line 3:"),
            ("Keys", "line 1:"),
            ("Keys melody A1", "line 1: unknown part `melody`"),
            ("tempo fast", "line 1: tempo needs"),
            ("tempo nan", "line 1: tempo needs"),
            (
                "tempo 90\ntempo 91\nB bass A1",
                "line 2: tempo is given twice",
            ),
            ("B bass A1\nB bass C1", "line 2: B bass is given twice"),
            (
                "D C1 X.......\nD c1 X.......",
                "line 2: D C1 is given twice",
            ),
            ("B bass |", "line 1: B bass has no music"),
            ("D C1 |", "line 1: D C1 has no music"),
            ("B bass - -", "B has only rests"),
            ("Keys = Anvil", "no music for Keys"),
            ("tempo 90", "no music"),
            ("", "no music"),
        ] {
            let e = error(text);
            assert!(e.contains(wants), "{text:?}: {e}");
        }
    }

    #[test]
    fn a_sketch_too_long_for_one_call_is_refused() {
        let bars = |n: usize| format!("Drums C1 {}", "x".repeat(16 * n));
        assert!(parse(&bars(MAX_NOTES / 16)).is_ok());
        let e = error(&bars(MAX_NOTES / 16 + 1));
        assert!(e.contains("too long") && e.contains("3000"), "{e}");
    }
}
