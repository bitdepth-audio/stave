//! The song's harmony track: key signatures and chords on the timeline,
//! each holding from its beat until the next. Saved in the session as
//! text (`{"beat": 0, "key": "D minor"}`, `{"beat": 4, "chord": "Am7/G"}`,
//! `"N.C."` for no chord) so a project file reads like a lead sheet.
//! A name Bloom cannot read is refused with its beat; nothing is guessed.

use serde::{Deserialize, Serialize};
use stave_harmony::{detect, parse_key, parse_or_none, HarmonyContext, Key, PitchSet, Symbol};

/// A key change at `beat`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyChange {
    pub beat: f64,
    pub key: Key,
}

/// A chord change at `beat`; `None` is no chord (N.C.).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChordChange {
    pub beat: f64,
    pub chord: Option<Symbol>,
}

/// The harmony track: changes sorted by beat, at most one of each kind
/// on a beat.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Harmony {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chords: Vec<ChordChange>,
}

/// Which kind of change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Key,
    Chord,
}

fn chord_name(c: &Option<Symbol>) -> String {
    c.map_or_else(|| stave_harmony::NO_CHORD[0].to_string(), |s| s.to_string())
}

fn check_beat(beat: f64) -> Result<(), String> {
    if beat.is_finite() && beat >= 0.0 {
        Ok(())
    } else {
        Err(format!(
            "a harmony change needs a beat of 0 or more, not {beat}"
        ))
    }
}

/// A chord name as the session and the API take it (`N.C.` for none).
pub fn read_chord(name: &str) -> Result<Option<Symbol>, String> {
    parse_or_none(name.trim()).map_err(|e| format!("`{name}` is not a chord: {e}"))
}

/// A key name as the session and the API take it.
pub fn read_key(name: &str) -> Result<Key, String> {
    parse_key(name.trim()).map_err(|e| format!("`{name}` is not a key: {e}"))
}

impl Serialize for KeyChange {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serde_json::json!({ "beat": self.beat, "key": self.key.to_string() }).serialize(s)
    }
}

impl Serialize for ChordChange {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serde_json::json!({ "beat": self.beat, "chord": chord_name(&self.chord) }).serialize(s)
    }
}

impl<'de> Deserialize<'de> for KeyChange {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            beat: f64,
            key: String,
        }
        let r = Raw::deserialize(d)?;
        check_beat(r.beat).map_err(serde::de::Error::custom)?;
        let key = read_key(&r.key)
            .map_err(|e| serde::de::Error::custom(format!("the key at beat {}: {e}", r.beat)))?;
        Ok(KeyChange { beat: r.beat, key })
    }
}

impl<'de> Deserialize<'de> for ChordChange {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            beat: f64,
            chord: String,
        }
        let r = Raw::deserialize(d)?;
        check_beat(r.beat).map_err(serde::de::Error::custom)?;
        let chord = read_chord(&r.chord)
            .map_err(|e| serde::de::Error::custom(format!("the chord at beat {}: {e}", r.beat)))?;
        Ok(ChordChange {
            beat: r.beat,
            chord,
        })
    }
}

impl Harmony {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.chords.is_empty()
    }

    /// Sorted, one change of a kind per beat (a later one wins), beats 0
    /// or more; else why not.
    pub fn tidy(mut self) -> Result<Harmony, String> {
        for b in self
            .keys
            .iter()
            .map(|k| k.beat)
            .chain(self.chords.iter().map(|c| c.beat))
        {
            check_beat(b)?;
        }
        self.keys.reverse();
        self.keys.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        self.keys
            .dedup_by(|later, earlier| later.beat == earlier.beat);
        self.chords.reverse();
        self.chords.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        self.chords
            .dedup_by(|later, earlier| later.beat == earlier.beat);
        Ok(self)
    }

    /// Whether it is already in [`tidy`](Self::tidy)'s form.
    pub fn is_tidy(&self) -> bool {
        self.clone().tidy().as_ref() == Ok(self)
    }

    /// Put key `key` at `beat`, replacing one there.
    pub fn set_key(&mut self, beat: f64, key: Key) -> Result<(), String> {
        check_beat(beat)?;
        self.keys.retain(|k| k.beat != beat);
        self.keys.push(KeyChange { beat, key });
        self.keys.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        Ok(())
    }

    /// Put chord `chord` (None: N.C.) at `beat`, replacing one there.
    pub fn set_chord(&mut self, beat: f64, chord: Option<Symbol>) -> Result<(), String> {
        check_beat(beat)?;
        self.chords.retain(|c| c.beat != beat);
        self.chords.push(ChordChange { beat, chord });
        self.chords.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        Ok(())
    }

    /// Take away the change of kind `what` at `beat`.
    pub fn remove(&mut self, beat: f64, what: What) -> Result<(), String> {
        let before = self.keys.len() + self.chords.len();
        match what {
            What::Key => self.keys.retain(|k| k.beat != beat),
            What::Chord => self.chords.retain(|c| c.beat != beat),
        }
        if self.keys.len() + self.chords.len() == before {
            let kind = if what == What::Key { "key" } else { "chord" };
            return Err(format!("there is no {kind} change at beat {beat}"));
        }
        Ok(())
    }

    /// The key in force at `beat`.
    pub fn key_at(&self, beat: f64) -> Option<Key> {
        self.keys
            .iter()
            .take_while(|k| k.beat <= beat)
            .last()
            .map(|k| k.key)
    }

    /// The chord in force at `beat` (None before the first, and under N.C.).
    pub fn chord_at(&self, beat: f64) -> Option<Symbol> {
        self.chords
            .iter()
            .take_while(|c| c.beat <= beat)
            .last()
            .and_then(|c| c.chord)
    }

    /// What a plugin is told at `beat`.
    pub fn context(&self, beat: f64) -> HarmonyContext {
        HarmonyContext::new(self.key_at(beat), self.chord_at(beat).as_ref())
    }
}

fn pitch_names(s: PitchSet) -> Vec<String> {
    s.iter().map(|p| p.to_string()).collect()
}

/// A chord as the API describes it: its name and the pitch classes it sounds.
pub fn chord_json(c: &Option<Symbol>) -> serde_json::Value {
    match c {
        Some(s) => serde_json::json!({
            "chord": s.to_string(),
            "root": s.root.to_string(),
            "bass": s.bass.unwrap_or(s.root).to_string(),
            "tones": pitch_names(s.tones()),
        }),
        None => serde_json::json!({ "chord": chord_name(c), "tones": [] }),
    }
}

/// A key as the API describes it, with its scale.
pub fn key_json(k: &Key) -> serde_json::Value {
    serde_json::json!({ "key": k.to_string(), "tonic": k.tonic.to_string(), "mode": k.mode.name(), "scale": pitch_names(k.scale()) })
}

/// The track as `GET /api/harmony` answers it, with what holds at `beat`
/// when one is asked for.
pub fn to_json(h: &Harmony, beat: Option<f64>) -> serde_json::Value {
    let keys: Vec<_> = h
        .keys
        .iter()
        .map(|k| {
            let mut v = key_json(&k.key);
            v["beat"] = k.beat.into();
            v
        })
        .collect();
    let chords: Vec<_> = h
        .chords
        .iter()
        .map(|c| {
            let mut v = chord_json(&c.chord);
            v["beat"] = c.beat.into();
            v
        })
        .collect();
    let mut out = serde_json::json!({ "keys": keys, "chords": chords });
    if let Some(b) = beat {
        out["at"] = serde_json::json!({
            "beat": b,
            "key": h.key_at(b).map(|k| key_json(&k)),
            "chord": chord_json(&h.chord_at(b)),
        });
    }
    out
}

/// One segment detection proposes.
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub start: f64,
    pub end: f64,
    pub outcome: detect::Outcome,
}

/// What detection found in a clip: its key (if one stands out) and its
/// chords, on song beats.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub key: detect::KeyGuess,
    pub segments: Vec<Proposal>,
}

/// The notes of MIDI clip `clip` as detection reads them, on song beats:
/// what plays of the clip between its start and its end.
pub fn clip_notes(clip: &crate::session::Clip) -> Vec<detect::NoteSpan> {
    let (from, to) = (clip.start, clip.start + clip.length);
    clip.notes
        .iter()
        .filter_map(|n| {
            let start = clip.start + n.beat - clip.offset;
            let end = start + n.len;
            (end > from && start < to).then(|| detect::NoteSpan {
                start: start.max(from),
                end: end.min(to),
                key: n.key,
                velocity: n.velocity,
            })
        })
        .collect()
}

/// Detect the key and chords of MIDI clip `clip` on a `grid`-beat grid.
pub fn detect_clip(clip: &crate::session::Clip, grid: f64) -> Detection {
    let notes = clip_notes(clip);
    let key = detect::key(&notes);
    let opts = detect::Options {
        grid,
        ..Default::default()
    };
    let segments = detect::chords(&notes, clip.start, clip.start + clip.length, key.key, opts)
        .into_iter()
        .map(|s| Proposal {
            start: s.start,
            end: s.end,
            outcome: s.outcome,
        })
        .collect();
    Detection { key, segments }
}

impl Detection {
    /// The harmony `base` becomes with this detection written over the
    /// span `from..to`: the key at `from` (when one stood out) and each
    /// named chord at its segment's start, replacing the chords there. An
    /// unresolved span gets N.C., never a guess (a silent one lets the
    /// chord before it hold), and what held at `to` holds again from `to`.
    pub fn apply(&self, base: &Harmony, from: f64, to: f64) -> Harmony {
        let mut h = base.clone();
        h.chords.retain(|c| c.beat < from || c.beat >= to);
        for s in &self.segments {
            let chord = match s.outcome {
                detect::Outcome::Chord { symbol, .. } => Some(symbol),
                detect::Outcome::Unresolved { .. } => None,
                detect::Outcome::Silent => continue,
            };
            h.chords.push(ChordChange {
                beat: s.start,
                chord,
            });
        }
        if !base.chords.iter().any(|c| c.beat == to) {
            h.chords.push(ChordChange {
                beat: to,
                chord: base.chord_at(to),
            });
        }
        if let Some(k) = self.key.key {
            h.keys.retain(|x| x.beat != from);
            h.keys.push(KeyChange { beat: from, key: k });
        }
        h.tidy().expect("detected beats are on the clip")
    }

    /// As `POST /api/harmony/detect` answers it.
    pub fn to_json(&self) -> serde_json::Value {
        let segments: Vec<_> = self
            .segments
            .iter()
            .map(|s| match &s.outcome {
                detect::Outcome::Chord {
                    symbol,
                    score,
                    margin,
                } => serde_json::json!({
                    "start": s.start, "end": s.end, "chord": symbol.to_string(),
                    "score": score, "margin": margin,
                }),
                detect::Outcome::Unresolved { candidates } => serde_json::json!({
                    "start": s.start, "end": s.end, "unresolved": true,
                    "candidates": candidates.iter().map(|(c, x)| serde_json::json!({"chord": c.to_string(), "score": x})).collect::<Vec<_>>(),
                }),
                detect::Outcome::Silent => serde_json::json!({ "start": s.start, "end": s.end, "silent": true }),
            })
            .collect();
        let ranked: Vec<_> = self
            .key
            .ranked
            .iter()
            .take(3)
            .map(|(k, r)| serde_json::json!({ "key": k.to_string(), "score": r }))
            .collect();
        serde_json::json!({
            "key": self.key.key.map(|k| k.to_string()),
            "key_candidates": ranked,
            "segments": segments,
            "unresolved": self.segments.iter().filter(|s| matches!(s.outcome, detect::Outcome::Unresolved { .. })).count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clip, Note};

    fn track() -> Harmony {
        let mut h = Harmony::default();
        h.set_key(0.0, read_key("D minor").unwrap()).unwrap();
        for (b, c) in [(0.0, "Dm7"), (4.0, "G7"), (8.0, "Cmaj7"), (12.0, "A7b9")] {
            h.set_chord(b, read_chord(c).unwrap()).unwrap();
        }
        h
    }

    #[test]
    fn each_change_holds_until_the_next() {
        let h = track();
        assert_eq!(h.chord_at(3.99).unwrap().to_string(), "Dm7");
        assert_eq!(h.chord_at(4.0).unwrap().to_string(), "G7");
        assert_eq!(h.chord_at(100.0).unwrap().to_string(), "A7b9");
        assert_eq!(h.key_at(50.0).unwrap().to_string(), "D minor");
        let mut h = h;
        h.set_chord(16.0, None).unwrap();
        assert_eq!(h.chord_at(17.0), None);
        assert_eq!(h.context(17.0).root(), None);
        assert_eq!(
            h.context(17.0).scale(),
            read_key("D minor").unwrap().scale()
        );
        assert_eq!(Harmony::default().context(0.0), HarmonyContext::NONE);
    }

    #[test]
    fn it_saves_as_text_and_reads_back() {
        let mut h = track();
        h.set_chord(16.0, None).unwrap();
        let json = serde_json::to_value(&h).unwrap();
        assert_eq!(
            json["keys"][0],
            serde_json::json!({"beat": 0.0, "key": "D minor"})
        );
        assert_eq!(
            json["chords"][3],
            serde_json::json!({"beat": 12.0, "chord": "A7b9"})
        );
        assert_eq!(
            json["chords"][4],
            serde_json::json!({"beat": 16.0, "chord": "N.C."})
        );
        let back: Harmony = serde_json::from_value(json).unwrap();
        assert_eq!(back, h);
    }

    #[test]
    fn a_name_bloom_cannot_read_is_refused_with_its_beat() {
        let e = serde_json::from_str::<Harmony>(r#"{"chords": [{"beat": 4, "chord": "H7"}]}"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("beat 4") && e.contains("H7"), "{e}");
        let e = serde_json::from_str::<Harmony>(r#"{"keys": [{"beat": 0, "key": "D minr"}]}"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("beat 0") && e.contains("D minr"), "{e}");
        assert!(
            serde_json::from_str::<Harmony>(r#"{"chords": [{"beat": -1, "chord": "C"}]}"#).is_err()
        );
    }

    #[test]
    fn a_project_without_harmony_saves_without_it_and_a_bad_one_fails_with_its_beat() {
        let plain = r#"{"format": 4, "next": 1, "tracks": []}"#;
        let s = crate::session::Session::parse(plain.as_bytes()).unwrap();
        assert!(s.harmony.is_empty());
        let saved = serde_json::to_value(&s).unwrap();
        assert!(
            saved.get("harmony").is_none(),
            "an older Bloom sees the file it always saw"
        );

        let with = r#"{"format": 4, "next": 1, "tracks": [],
            "harmony": {"chords": [{"beat": 4, "chord": "G7"}, {"beat": 0, "chord": "Dm7"}]}}"#;
        let s = crate::session::Session::parse(with.as_bytes()).unwrap();
        assert_eq!(s.harmony.chords[0].beat, 0.0, "sorted as it loads");
        assert_eq!(
            serde_json::to_value(&s).unwrap()["harmony"]["chords"][1]["chord"],
            "G7"
        );

        let bad = r#"{"format": 4, "next": 1, "tracks": [], "harmony": {"chords": [{"beat": 8, "chord": "G7#"}]}}"#;
        let e = crate::session::Session::parse(bad.as_bytes())
            .err()
            .unwrap();
        assert!(e.contains("beat 8") && e.contains("G7#"), "{e}");
    }

    #[test]
    fn edits_replace_on_a_beat_and_removing_nothing_is_refused() {
        let mut h = track();
        h.set_chord(4.0, read_chord("G7sus4").unwrap()).unwrap();
        assert_eq!(h.chords.len(), 4);
        assert_eq!(h.chord_at(5.0).unwrap().to_string(), "G7sus4");
        h.remove(4.0, What::Chord).unwrap();
        assert_eq!(h.chord_at(5.0).unwrap().to_string(), "Dm7");
        assert!(h.remove(4.0, What::Chord).is_err());
        assert!(h.remove(4.0, What::Key).is_err());
        assert!(h.set_chord(f64::NAN, None).is_err());
        assert!(h.is_tidy());
    }

    #[test]
    fn detection_reads_a_clip_on_song_beats_and_writes_only_what_it_named() {
        // Dm7 G7 Cmaj7 then a cluster, a bar each, in a clip at beat 8
        // that starts one bar into its notes (the first bar is trimmed off).
        let chord = |bar: f64, keys: &[u8]| -> Vec<Note> {
            keys.iter()
                .map(|&k| Note::new(bar * 4.0, 4.0, k, 0.8))
                .collect()
        };
        let mut notes: Vec<Note> = Vec::new();
        notes.extend(chord(0.0, &[40, 52, 55, 59])); // Em7, trimmed off
        notes.extend(chord(1.0, &[38, 53, 57, 60, 62]));
        notes.extend(chord(2.0, &[43, 53, 59, 62, 67]));
        notes.extend(chord(3.0, &[36, 55, 59, 64, 67]));
        notes.extend(chord(4.0, &[60, 61, 62, 63]));
        let clip = Clip {
            id: 1,
            name: "Keys".into(),
            file: String::new(),
            start: 8.0,
            offset: 4.0,
            length: 16.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: notes.into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        let d = detect_clip(&clip, 1.0);
        let named: Vec<(f64, String)> = d
            .segments
            .iter()
            .filter_map(|s| match &s.outcome {
                detect::Outcome::Chord { symbol, .. } => Some((s.start, symbol.to_string())),
                _ => None,
            })
            .collect();
        assert_eq!(
            named,
            vec![
                (8.0, "Dm7".into()),
                (12.0, "G7".into()),
                (16.0, "Cmaj7".into())
            ]
        );
        assert!(matches!(
            d.segments.last().unwrap().outcome,
            detect::Outcome::Unresolved { .. }
        ));

        let mut base = Harmony::default();
        base.set_chord(0.0, read_chord("F").unwrap()).unwrap();
        base.set_chord(10.0, read_chord("Bb").unwrap()).unwrap(); // inside: replaced
        base.set_chord(30.0, read_chord("E7").unwrap()).unwrap();
        let h = d.apply(&base, clip.start, clip.start + clip.length);
        let names: Vec<(f64, String)> = h
            .chords
            .iter()
            .map(|c| (c.beat, chord_name(&c.chord)))
            .collect();
        assert_eq!(
            names,
            vec![
                (0.0, "F".into()),
                (8.0, "Dm7".into()),
                (12.0, "G7".into()),
                (16.0, "Cmaj7".into()),
                (20.0, "N.C.".into()),
                (24.0, "Bb".into()),
                (30.0, "E7".into())
            ]
        );
        let json = d.to_json();
        assert_eq!(json["unresolved"], 1);
        assert_eq!(json["segments"][0]["chord"], "Dm7");
    }
}
