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
    let end = t.clips.iter().map(|c| c.end(tempo)).max_by(f64::total_cmp)?;
    Some((start * 60.0 / tempo, end * 60.0 / tempo))
}

/// The song's end: the last clip end on any track, seconds.
pub fn song_end(tracks: &[Track], tempo: f64) -> f64 {
    tracks.iter().filter_map(|t| track_span(t, tempo)).map(|s| s.1).fold(0.0, f64::max)
}

/// `range` in seconds.
pub fn range_seconds(range: Range, t: &Transport, tracks: &[Track]) -> Result<(f64, f64), String> {
    let (a, b) = match range {
        Range::Song => (0.0, song_end(tracks, t.tempo)),
        Range::Loop => (t.seconds(t.loop_start), t.seconds(t.loop_start + t.loop_len)),
        Range::Beats(a, b) => (t.seconds(a.max(0.0)), t.seconds(b)),
    };
    if b > a { Ok((a, b)) } else { Err("nothing to export: the range is empty".into()) }
}

/// A frozen track's audio as a region, if it is frozen and the file is loaded.
pub fn frozen_region(t: &Track, media: &Library, sample_rate: f64, tempo: f64) -> Option<Region> {
    let m = media.get(t.frozen.as_deref()?)?;
    let start = t.frozen_start.map(|beat| beat * 60.0 / tempo).or_else(|| track_span(t, tempo).map(|r| r.0))?;
    let len = m.data.first().map_or(0, Vec::len) as u64;
    Some(Region { data: m.data.clone(), start: (start * sample_rate).round() as u64, offset: 0, len, fade_in: 0, fade_out: 0 })
}
