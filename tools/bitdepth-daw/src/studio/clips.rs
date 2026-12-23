//! Clip editing: move (also to another track), trim, fade, split,
//! duplicate, delete, copy and paste. A track's clips never overlap: a
//! clip placed over others trims, splits or removes what it covers, as
//! in Ableton. Every operation is one undo step.

use super::{Shared, Studio};
use crate::session::{Clip, Kind, DETUNE, TRANSPOSE};

/// Shortest clip, in its own unit (seconds for audio, beats for MIDI).
const MIN_LEN: f64 = 0.01;

/// A clip as copied: its place relative to the first copied clip.
#[derive(Clone)]
pub struct Copied {
    pub clip: Clip,
    /// Beats after the earliest copied clip's start.
    pub at: f64,
}

impl Studio {
    /// The track index and clip index of clip `id` (a frozen track's
    /// clips are locked: never found).
    pub(super) fn find_clip(&self, id: u32) -> Option<(usize, usize)> {
        self.session
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.frozen.is_none())
            .find_map(|(ti, t)| t.clips.iter().position(|c| c.id == id).map(|ci| (ti, ci)))
    }

    fn new_clip_id(&mut self) -> u32 {
        self.session.next_clip += 1;
        self.session.next_clip
    }

    /// Put `clip` on track `ti`, clearing room for it.
    pub(super) fn place(&mut self, ti: usize, clip: Clip) {
        let tempo = self.session.transport.tempo;
        let (a, b) = (clip.start, clip.end(tempo));
        let mut kept = Vec::new();
        for c in std::mem::take(&mut self.session.tracks[ti].clips) {
            let (ca, cb) = (c.start, c.end(tempo));
            if cb <= a || ca >= b {
                kept.push(c);
                continue;
            }
            // The part before the new clip.
            if ca < a {
                let mut left = c.clone();
                left.length = c.units(a - ca, tempo);
                left.fade_out = left.fade_out.min(left.length);
                kept.push(left);
            }
            // The part after it.
            if cb > b {
                let cut = c.units(b - ca, tempo);
                let mut right = c.clone();
                right.start = b;
                right.offset += cut;
                right.length -= cut;
                right.fade_in = right.fade_in.min(right.length);
                if ca < a {
                    right.id = 0;
                }
                kept.push(right);
            }
        }
        for c in &mut kept {
            if c.id == 0 {
                c.id = self.new_clip_id();
            }
        }
        // Slivers of what it covered go; the clip itself stays, even one
        // shorter than MIN_LEN (its whole file may be: a 5 ms click).
        kept.retain(|c| c.length >= MIN_LEN);
        kept.push(clip);
        kept.sort_by(|x, y| x.start.total_cmp(&y.start));
        self.session.tracks[ti].clips = kept.into();
    }

    fn take_clip(&mut self, id: u32) -> Option<(usize, Clip)> {
        let (ti, ci) = self.find_clip(id)?;
        Some((ti, self.session.tracks[ti].clips.remove(ci)))
    }

    /// Save, rebuild the playlists.
    fn clips_changed(&mut self) {
        self.save();
        self.rebuild();
    }
}

/// Move clip `id` to beat `start` on track `to` (an audio track).
pub fn move_clip(st: &Shared, id: u32, to: u32, start: f64) {
    let mut s = crate::studio::lock(st);
    // A clip moves only between tracks of its own kind (audio to audio, MIDI to MIDI).
    let Some((from, _)) = s.find_clip(id) else {
        return;
    };
    let kind = s.session.tracks[from].kind;
    let Some(ti) = s
        .session
        .tracks
        .iter()
        .position(|t| t.id == to && t.kind == kind && t.frozen.is_none())
    else {
        return;
    };
    s.checkpoint("Move clip", None);
    if let Some((_, mut c)) = s.take_clip(id) {
        c.start = start.max(0.0);
        s.place(ti, c);
    }
    s.clips_changed();
}

/// Move several clips at once, one undo step: each `(clip, track, start)`.
/// All are lifted out before any is placed, so clips of the group never
/// trim each other on the way; a clip whose target track is missing, of
/// another kind or frozen stays on its own track.
pub fn move_clips(st: &Shared, moves: &[(u32, u32, f64)]) {
    let mut s = crate::studio::lock(st);
    if moves.is_empty() {
        return;
    }
    s.checkpoint("Move clips", None);
    let mut lifted = Vec::new();
    for &(id, to, start) in moves {
        let Some((from, _)) = s.find_clip(id) else {
            continue;
        };
        let kind = s.session.tracks[from].kind;
        let home = s.session.tracks[from].id;
        let target = if s
            .session
            .tracks
            .iter()
            .any(|t| t.id == to && t.kind == kind && t.frozen.is_none())
        {
            to
        } else {
            home
        };
        if let Some((_, mut c)) = s.take_clip(id) {
            c.start = start.max(0.0);
            lifted.push((target, c));
        }
    }
    for (to, c) in lifted {
        if let Some(ti) = s.session.tracks.iter().position(|t| t.id == to) {
            s.place(ti, c);
        }
    }
    s.clips_changed();
}

/// Trim clip `id`: its new start (beats), offset into its source and
/// length (seconds for audio, kept within its file; beats for MIDI).
pub fn trim_clip(st: &Shared, id: u32, start: f64, offset: f64, length: f64) {
    let mut s = crate::studio::lock(st);
    let Some((ti, ci)) = s.find_clip(id) else {
        return;
    };
    let file_len = s
        .media
        .get(&s.session.tracks[ti].clips[ci].file)
        .map_or(f64::MAX, |m| m.seconds);
    // Some older sessions contain sources shorter than an editable clip.
    if file_len < MIN_LEN {
        return;
    }
    s.checkpoint("Trim clip", None);
    let (_, mut c) = s.take_clip(id).expect("found above");
    c.offset = offset.clamp(0.0, (file_len - MIN_LEN).max(0.0));
    c.start = start.max(0.0);
    // (max/min, not clamp: a file shorter than MIN_LEN would panic clamp.)
    c.length = length.min(file_len - c.offset).max(MIN_LEN.min(file_len));
    c.fade_in = c.fade_in.min(c.length);
    c.fade_out = c.fade_out.min(c.length - c.fade_in);
    s.place(ti, c);
    s.clips_changed();
}

/// Set clip `id`'s fades (its own unit, as its length; together at most its length).
pub fn set_fades(st: &Shared, id: u32, fade_in: f64, fade_out: f64) {
    let mut s = crate::studio::lock(st);
    let Some((ti, ci)) = s.find_clip(id) else {
        return;
    };
    s.checkpoint("Fade clip", None);
    let c = &mut s.session.tracks[ti].clips[ci];
    c.fade_in = fade_in.clamp(0.0, c.length);
    c.fade_out = fade_out.clamp(0.0, c.length - c.fade_in);
    s.clips_changed();
}

/// Set audio clip `id`'s pitch: `transpose` semitones and `detune` cents
/// (clamped to their ranges); its length and timing stay. A drag of
/// either is one undo step. The clip is silent until its pitched audio
/// is rendered (see `media::pitch`). Refused for a MIDI clip.
pub fn set_pitch(st: &Shared, id: u32, transpose: i32, detune: i32) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let (ti, ci) = s
        .find_clip(id)
        .ok_or("no such clip (or its track is frozen)")?;
    if s.session.tracks[ti].clips[ci].is_midi() {
        return Err("only audio clips have a pitch: transpose MIDI notes in the piano roll".into());
    }
    let (t, d) = (
        transpose.clamp(*TRANSPOSE.start(), *TRANSPOSE.end()),
        detune.clamp(*DETUNE.start(), *DETUNE.end()),
    );
    let c = &s.session.tracks[ti].clips[ci];
    if (c.transpose, c.detune) == (t, d) {
        return Ok(());
    }
    s.checkpoint("Pitch clip", Some(super::history::key(("clip pitch", id))));
    let c = &mut s.session.tracks[ti].clips[ci];
    (c.transpose, c.detune) = (t, d);
    s.clips_changed();
    Ok(())
}

/// Split each of `ids` that spans beat `at` into two clips there.
pub fn split(st: &Shared, ids: &[u32], at: f64) {
    let mut s = crate::studio::lock(st);
    let tempo = s.session.transport.tempo;
    let hits: Vec<u32> = ids
        .iter()
        .copied()
        .filter(|id| {
            s.find_clip(*id).is_some_and(|(ti, ci)| {
                let c = &s.session.tracks[ti].clips[ci];
                c.start < at && at < c.end(tempo)
            })
        })
        .collect();
    if hits.is_empty() {
        return;
    }
    s.checkpoint("Split clip", None);
    for id in hits {
        let (ti, ci) = s.find_clip(id).expect("checked");
        let cut = {
            let c = &s.session.tracks[ti].clips[ci];
            c.units(at - c.start, tempo)
        };
        let new_id = s.new_clip_id();
        let c = &mut s.session.tracks[ti].clips[ci];
        let mut right = c.clone();
        c.length = cut;
        c.fade_out = 0.0;
        c.fade_in = c.fade_in.min(cut);
        right.id = new_id;
        right.start = at;
        right.offset += cut;
        right.length -= cut;
        right.fade_in = 0.0;
        right.fade_out = right.fade_out.min(right.length);
        s.session.tracks[ti].clips.insert(ci + 1, right);
    }
    s.clips_changed();
}

/// Copy `ids` (on their own tracks) so the earliest copy starts at beat
/// `to`, or right after the last of `ids` without one; returns the new
/// clips' ids.
pub fn duplicate(st: &Shared, ids: &[u32], to: Option<f64>) -> Vec<u32> {
    let mut s = crate::studio::lock(st);
    let tempo = s.session.transport.tempo;
    let found: Vec<(usize, Clip)> = ids
        .iter()
        .filter_map(|id| {
            s.find_clip(*id)
                .map(|(ti, ci)| (ti, s.session.tracks[ti].clips[ci].clone()))
        })
        .collect();
    let Some(first) = found.iter().map(|(_, c)| c.start).reduce(f64::min) else {
        return Vec::new();
    };
    let last = found
        .iter()
        .map(|(_, c)| c.end(tempo))
        .fold(first, f64::max);
    let shift = to.map_or(last, |at| at.max(0.0)) - first;
    s.checkpoint("Duplicate clips", None);
    let mut out = Vec::new();
    for (ti, mut c) in found {
        c.id = s.new_clip_id();
        c.start += shift;
        out.push(c.id);
        s.place(ti, c);
    }
    s.clips_changed();
    out
}

pub fn delete_clips(st: &Shared, ids: &[u32]) {
    let mut s = crate::studio::lock(st);
    if !ids.iter().any(|id| s.find_clip(*id).is_some()) {
        return;
    }
    s.checkpoint("Delete clips", None);
    for id in ids {
        s.take_clip(*id);
    }
    s.clips_changed();
}

/// The clips `ids`, for pasting later.
pub fn copy(st: &Shared, ids: &[u32]) -> Vec<Copied> {
    let s = crate::studio::lock(st);
    let clips: Vec<Clip> = ids
        .iter()
        .filter_map(|id| {
            s.find_clip(*id)
                .map(|(ti, ci)| s.session.tracks[ti].clips[ci].clone())
        })
        .collect();
    let first = clips.iter().map(|c| c.start).fold(f64::MAX, f64::min);
    clips
        .into_iter()
        .map(|c| Copied {
            at: c.start - first,
            clip: c,
        })
        .collect()
}

/// Paste copied clips onto track `track` from beat `at`; returns their ids.
pub fn paste(st: &Shared, clips: &[Copied], track: u32, at: f64) -> Vec<u32> {
    let mut s = crate::studio::lock(st);
    let Some(ti) = s
        .session
        .tracks
        .iter()
        .position(|t| t.id == track && t.kind == Kind::Audio && t.frozen.is_none())
    else {
        return Vec::new();
    };
    if clips.is_empty() {
        return Vec::new();
    }
    s.checkpoint("Paste clips", None);
    let mut out = Vec::new();
    for c in clips {
        let mut clip = c.clip.clone();
        clip.id = s.new_clip_id();
        clip.start = at + c.at;
        out.push(clip.id);
        s.place(ti, clip);
    }
    s.clips_changed();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Track, Transport};

    fn clip(id: u32, start: f64, length: f64) -> Clip {
        Clip {
            id,
            name: String::new(),
            file: "f.wav".into(),
            start,
            offset: 0.0,
            length,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        }
    }

    fn studio(clips: Vec<Clip>) -> Studio {
        let mut t = Track::new(1, Kind::Audio, String::new());
        t.clips = clips.into();
        let mut s = Studio::empty(std::env::temp_dir());
        s.session.transport = Transport {
            tempo: 60.0,
            ..Transport::default()
        };
        s.session.tracks = vec![t].into();
        s.session.next_clip = 100;
        s
    }

    fn spans(s: &Studio) -> Vec<(f64, f64, f64)> {
        s.session.tracks[0]
            .clips
            .iter()
            .map(|c| (c.start, c.offset, c.length))
            .collect()
    }

    #[test]
    fn placing_inside_a_clip_splits_it_around() {
        // At 60 BPM a beat is a second.
        let mut s = studio(vec![clip(1, 0.0, 10.0)]);
        s.place(0, clip(2, 3.0, 2.0));
        assert_eq!(
            spans(&s),
            vec![(0.0, 0.0, 3.0), (3.0, 0.0, 2.0), (5.0, 5.0, 5.0)]
        );
    }

    #[test]
    fn placing_over_edges_trims_and_covering_removes() {
        let mut s = studio(vec![
            clip(1, 0.0, 4.0),
            clip(2, 5.0, 2.0),
            clip(3, 8.0, 4.0),
        ]);
        s.place(0, clip(4, 3.0, 7.0));
        assert_eq!(
            spans(&s),
            vec![(0.0, 0.0, 3.0), (3.0, 0.0, 7.0), (10.0, 2.0, 2.0)]
        );
    }

    #[test]
    fn a_pitched_clip_plays_its_render_once_ready_and_the_render_goes_when_unpitched() {
        let mut s = studio(vec![clip(1, 0.0, 0.25)]);
        let tone: Vec<f32> = (0..12_000)
            .map(|t| (t as f32 * 0.0576).sin() * 0.5)
            .collect();
        std::sync::Arc::make_mut(&mut s.media).insert(
            "f.wav".into(),
            crate::media::from_channels(vec![tone], 48_000),
        );
        let st: Shared = std::sync::Arc::new(std::sync::Mutex::new(s));
        set_pitch(&st, 1, 2, 30).unwrap();
        let key = crate::media::pitch::key("f.wav", 230).into_owned();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !crate::studio::lock(&st).media.contains_key(&key)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
            crate::studio::poll(&st);
        }
        {
            let s = crate::studio::lock(&st);
            let m = s.media.get(&key).expect("rendered");
            assert_eq!(m.audio.frames() as usize, 12_000, "same length");
            assert_eq!(s.session.tracks[0].clips[0].source(), key.as_str());
        }
        set_pitch(&st, 1, 0, 0).unwrap();
        let s = crate::studio::lock(&st);
        assert!(
            !s.media.contains_key(&key),
            "a render no clip plays is let go"
        );
        assert!(s.media.contains_key("f.wav"));
    }

    #[test]
    fn trimming_a_clip_of_a_file_shorter_than_the_shortest_clip_does_not_panic() {
        let mut s = studio(vec![clip(1, 0.0, 0.004)]);
        let m = crate::media::Media {
            audio: crate::media::Audio::resident(vec![vec![0.0; 200]]),
            spans: None,
            peaks: Default::default(),
            rate: 48_000,
            seconds: 0.004,
        };
        std::sync::Arc::make_mut(&mut s.media).insert("f.wav".into(), std::sync::Arc::new(m));
        let st: Shared = std::sync::Arc::new(std::sync::Mutex::new(s));
        trim_clip(&st, 1, 0.0, 0.0, 1.0);
        let s = crate::studio::lock(&st);
        assert!(
            (s.session.tracks[0].clips[0].length - 0.004).abs() < 1e-12,
            "kept within its file"
        );
    }
}
