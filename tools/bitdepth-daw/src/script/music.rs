//! Music theory and unit helpers exposed to Bloom scripts (`music` and `daw.note`/`daw.pitch`).
//! Note names follow Bloom's piano roll convention: `C3` = MIDI 60 (middle C).

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Parse a note name (`"C3"` -> `60`, `"F#2"` -> `54`, `"Bb4"` -> `82`).
pub fn note_to_midi(name: &str) -> Result<u8, String> {
    let bad = || format!("`{name}` is not a note name (e.g. C3, F#2, Bb4; C3 = MIDI 60)");
    let mut chars = name.trim().chars().peekable();
    let pc: i32 = match chars.next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => return Err(bad()),
    };
    let mut shift = 0i32;
    while let Some(&c) = chars.peek() {
        match c {
            '#' | '♯' => shift += 1,
            'b' | '♭' => shift -= 1,
            _ => break,
        }
        chars.next();
    }
    let octave: i32 = chars.collect::<String>().parse().map_err(|_| bad())?;
    let k = (octave + 2) * 12 + pc + shift;
    u8::try_from(k)
        .ok()
        .filter(|k| *k <= 127)
        .ok_or_else(|| format!("`{name}` is outside MIDI's range (C-2 to G8)"))
}

/// Format a MIDI key (`0..=127`) as a Bloom note name (`60` -> `"C3"`).
pub fn midi_to_note(key: u8) -> String {
    let k = key.min(127);
    format!("{}{}", NAMES[usize::from(k % 12)], i32::from(k / 12) - 2)
}

/// Semitone intervals for standard musical scales.
pub fn scale_intervals(kind: &str) -> Result<&'static [i32], String> {
    let norm = kind.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    Ok(match norm.as_str() {
        "major" | "ionian" => &[0, 2, 4, 5, 7, 9, 11],
        "minor" | "natural_minor" | "aeolian" => &[0, 2, 3, 5, 7, 8, 10],
        "harmonic_minor" => &[0, 2, 3, 5, 7, 8, 11],
        "melodic_minor" => &[0, 2, 3, 5, 7, 9, 11],
        "dorian" => &[0, 2, 3, 5, 7, 9, 10],
        "phrygian" => &[0, 1, 3, 5, 7, 8, 10],
        "lydian" => &[0, 2, 4, 6, 7, 9, 11],
        "mixolydian" => &[0, 2, 4, 5, 7, 9, 10],
        "locrian" => &[0, 1, 3, 5, 6, 8, 10],
        "pentatonic_major" | "major_pentatonic" => &[0, 2, 4, 7, 9],
        "pentatonic_minor" | "minor_pentatonic" | "pentatonic" => &[0, 3, 5, 7, 10],
        "blues" => &[0, 3, 5, 6, 7, 10],
        "whole_tone" => &[0, 2, 4, 6, 8, 10],
        "chromatic" => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        _ => return Err(format!("unknown scale `{kind}` (try major, minor, dorian, pentatonic_minor, blues, harmonic_minor)")),
    })
}

/// Build scale MIDI keys starting from `root` over `octaves` (default 1).
pub fn build_scale(root: u8, kind: &str, octaves: u8) -> Result<Vec<u8>, String> {
    let intervals = scale_intervals(kind)?;
    let octs = octaves.clamp(1, 10);
    let mut keys = Vec::new();
    for o in 0..octs {
        for &iv in intervals {
            let k = i32::from(root) + i32::from(o) * 12 + iv;
            if (0..=127).contains(&k) {
                keys.push(k as u8);
            }
        }
    }
    Ok(keys)
}

/// Build chord MIDI keys from `root`, `quality`, and `inversion` (`0..`).
pub fn build_chord(root: u8, quality: &str, inversion: i32) -> Result<Vec<u8>, String> {
    let q = quality.trim();
    let intervals: &[i32] = match q.to_ascii_lowercase().as_str() {
        "" | "maj" | "major" => &[0, 4, 7],
        "m" | "min" | "minor" | "-" => &[0, 3, 7],
        "5" | "power" => &[0, 7],
        "dim" | "o" => &[0, 3, 6],
        "dim7" | "o7" => &[0, 3, 6, 9],
        "m7b5" | "half_dim" | "ø" => &[0, 3, 6, 10],
        "aug" | "+" => &[0, 4, 8],
        "sus2" => &[0, 2, 7],
        "sus4" | "sus" => &[0, 5, 7],
        "6" | "maj6" => &[0, 4, 7, 9],
        "m6" | "min6" => &[0, 3, 7, 9],
        "7" | "dom7" => &[0, 4, 7, 10],
        "maj7" | "ma7" => &[0, 4, 7, 11],
        "m7" | "min7" | "-7" => &[0, 3, 7, 10],
        "mmaj7" | "minmaj7" => &[0, 3, 7, 11],
        "add9" => &[0, 4, 7, 14],
        "madd9" => &[0, 3, 7, 14],
        "9" | "dom9" => &[0, 4, 7, 10, 14],
        "maj9" => &[0, 4, 7, 11, 14],
        "m9" | "min9" => &[0, 3, 7, 10, 14],
        "11" => &[0, 4, 7, 10, 14, 17],
        "m11" | "min11" => &[0, 3, 7, 10, 14, 17],
        "13" => &[0, 4, 7, 10, 14, 21],
        _ => return Err(format!("unknown chord quality `{quality}` (try maj, min, 7, maj7, min7, dim, aug, sus2, sus4, add9, 9, min9, maj9, power)")),
    };
    let mut pitches: Vec<i32> = intervals.iter().map(|iv| i32::from(root) + iv).collect();
    let n = pitches.len();
    if n > 0 {
        if inversion > 0 {
            for _ in 0..(inversion as usize) {
                let first = pitches.remove(0);
                pitches.push(first + 12);
            }
        } else if inversion < 0 {
            for _ in 0..((-inversion) as usize) {
                let last = pitches.pop().unwrap();
                pitches.insert(0, last - 12);
            }
        }
    }
    pitches
        .into_iter()
        .map(|k| {
            u8::try_from(k)
                .ok()
                .filter(|k| *k <= 127)
                .ok_or_else(|| format!("chord note MIDI {k} is outside 0..=127"))
        })
        .collect()
}

pub fn gain_to_db(gain: f64) -> f64 {
    if gain <= 0.000_316_227_766 {
        -70.0
    } else {
        (20.0 * gain.log10()).max(-70.0)
    }
}
