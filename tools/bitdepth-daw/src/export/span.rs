//! Where renders start and end in song time, and where a frozen track's
//! audio sits: a track's span runs from its first clip's start to its
//! last clip's end, and its freeze file plays from that start.

use crate::media::Library;
use crate::processors::Region;
use crate::session::{Track, Transport};

use super::options::Range;

/// Seconds a track's clips span, first start to last end.
pub fn track_span(t: &Track, tempo: f64) -> Option<(f64, f64)> {
    let start = t.clips.iter().map(|c| c.start).min_by(f64::total_cmp)?;
    let end = t
        .clips
        .iter()
        .map(|c| c.end(tempo))
        .max_by(f64::total_cmp)?;
    Some((start * 60.0 / tempo, end * 60.0 / tempo))
}

/// The song's end: the last clip end on a track that is heard, seconds.
/// Muted tracks (a reference track, say) and, when any track is soloed,
/// the tracks that are not, never lengthen it: their clips would only add
/// silence to the end of the render. A muted group mutes what is in it; a
/// soloed group solos it (see [`crate::session::groups::audible`]).
pub fn song_end(tracks: &[Track], tempo: f64) -> f64 {
    let heard = crate::session::groups::audible(tracks);
    tracks
        .iter()
        .zip(heard)
        .filter(|(_, heard)| *heard)
        .filter_map(|(t, _)| track_span(t, tempo))
        .map(|s| s.1)
        .fold(0.0, f64::max)
}

/// `range` in seconds.
pub fn range_seconds(range: Range, t: &Transport, tracks: &[Track]) -> Result<(f64, f64), String> {
    let (a, b) = match range {
        Range::Song => (0.0, song_end(tracks, t.tempo)),
        Range::Loop => (
            t.seconds(t.loop_start),
            t.seconds(t.loop_start + t.loop_len),
        ),
        Range::Beats(a, b) => (t.seconds(a.max(0.0)), t.seconds(b)),
    };
    if b > a {
        Ok((a, b))
    } else {
        Err("nothing to export: the range is empty".into())
    }
}

/// A frozen track's audio as regions, if it is frozen and the file is
/// open: the whole file from the freeze's start, or, for a freeze that
/// keeps only what is heard, one region a span.
pub fn frozen_region(
    t: &Track,
    media: &Library,
    sample_rate: f64,
    tempo: f64,
) -> Option<Vec<Region>> {
    let m = media.get(t.frozen.as_deref()?)?;
    let start = t
        .frozen_start
        .map(|beat| beat * 60.0 / tempo)
        .or_else(|| track_span(t, tempo).map(|r| r.0))?;
    let start = (start * sample_rate).round() as u64;
    let region = |at: u64, offset: u64, len: u64| Region {
        audio: m.audio.clone(),
        start: start + at,
        offset,
        len,
        fade_in: 0,
        fade_out: 0,
        gain: 1.0,
    };
    Some(match &m.spans {
        Some(spans) => spans
            .iter()
            .map(|s| region(s.at, s.offset, s.len))
            .collect(),
        None => vec![region(0, 0, m.audio.frames())],
    })
}

#[cfg(test)]
mod song_end_tests {
    use super::*;
    use crate::session::{Clip, Kind};

    fn track(id: u32, end_beats: f64) -> Track {
        let mut t = Track::new(id, Kind::Audio, String::new());
        t.clips.push(Clip {
            id,
            name: String::new(),
            file: "a.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: end_beats * 0.5,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        t
    }

    #[test]
    fn muted_and_unsoloed_tracks_do_not_lengthen_the_song() {
        // At 120 BPM a beat is 0.5 s; lengths above are seconds.
        let (a, mut reference) = (track(1, 20.0), track(2, 600.0));
        assert_eq!(song_end(&[a.clone(), reference.clone()], 120.0), 300.0);
        reference.mute = true;
        assert_eq!(song_end(&[a.clone(), reference.clone()], 120.0), 10.0);
        reference.mute = false;
        let mut solo = a.clone();
        solo.solo = true;
        assert_eq!(song_end(&[solo, reference.clone()], 120.0), 10.0);
    }

    #[test]
    fn a_groups_mute_and_solo_decide_its_childrens_clips() {
        let mut group = Track::new(9, Kind::Group, String::new());
        let (mut a, b) = (track(1, 20.0), track(2, 600.0));
        a.group = Some(9);
        let tracks = |g: &Track, a: &Track| [g.clone(), a.clone(), b.clone()];
        group.solo = true;
        assert_eq!(
            song_end(&tracks(&group, &a), 120.0),
            10.0,
            "the soloed group's child"
        );
        group.solo = false;
        group.mute = true;
        assert_eq!(
            song_end(&tracks(&group, &a), 120.0),
            300.0,
            "muted with its group"
        );
    }
}
