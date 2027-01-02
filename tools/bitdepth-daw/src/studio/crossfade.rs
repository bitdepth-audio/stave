//! Crossfades: where one clip ends and the next on the same track begins,
//! both reach across the boundary by half the crossfade and fade over the
//! overlap (equal length, centred on the cut), so the join is seamless.

use super::{Shared, Studio};

/// The default crossfade, seconds.
pub const CROSSFADE_S: f64 = 0.02;
/// Clips whose ends are this close (seconds) count as touching.
const TOUCH_S: f64 = 0.002;

impl Studio {
    /// Crossfade clip `id` into the clip that starts where it ends, over
    /// `len` seconds (less where either clip has no material to spare).
    /// Returns whether there was a next clip.
    fn crossfade(&mut self, id: u32, len: f64) -> bool {
        let Some((ti, ci)) = self.find_clip(id) else {
            return false;
        };
        let tempo = self.session.transport.tempo;
        let t = &self.session.tracks[ti];
        let a = &t.clips[ci];
        // MIDI clips have no audio to blend.
        if a.is_midi() {
            return false;
        }
        let end = a.end(tempo);
        let Some(bi) = t
            .clips
            .iter()
            .position(|c| c.id != id && ((c.start - end) * 60.0 / tempo).abs() < TOUCH_S)
        else {
            return false;
        };
        let b = &t.clips[bi];
        // What each side can reach: `a` up to its file's end, `b` back to its file's start.
        let a_spare = self
            .media
            .get(&a.file)
            .map_or(f64::MAX, |m| m.seconds - a.offset - a.length);
        let half = (len / 2.0)
            .min(a_spare.max(0.0))
            .min(b.offset)
            .min(a.length / 2.0)
            .min(b.length / 2.0);
        if half <= 0.0 {
            return true;
        }
        self.checkpoint("Crossfade", None);
        let half_beats = half * tempo / 60.0;
        let t = &mut self.session.tracks[ti];
        let a = &mut t.clips[ci];
        a.length += half;
        a.fade_out = 2.0 * half;
        // Fades never add up to more than the clip (editing them assumes so).
        a.fade_in = a.fade_in.min(a.length - a.fade_out);
        let b = &mut t.clips[bi];
        b.start -= half_beats;
        b.offset -= half;
        b.length += half;
        b.fade_in = 2.0 * half;
        b.fade_out = b.fade_out.min(b.length - b.fade_in);
        true
    }
}

/// Crossfade each selected clip into the clip after it.
pub fn crossfade(st: &Shared, clips: &[u32]) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let mut any = false;
    for &id in clips {
        any |= s.crossfade(id, CROSSFADE_S);
    }
    if !any {
        return Err("select an audio clip that another clip follows directly".into());
    }
    s.save();
    s.rebuild();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clip, Kind, Track};

    #[test]
    fn crossfade_overlaps_both_clips_by_half_each() {
        let mut s = Studio::empty(std::env::temp_dir());
        let mut t = Track::new(1, Kind::Audio, String::new());
        // At 120 bpm a beat is 0.5 s: `a` covers beats 0..4, `b` 4..8.
        let clip = |id, start, offset| Clip {
            id,
            name: String::new(),
            file: "f.wav".into(),
            start,
            offset,
            length: 2.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        t.clips = vec![clip(1, 0.0, 0.0), clip(2, 4.0, 1.0)].into();
        s.session.tracks = vec![t].into();
        assert!(s.crossfade(1, 0.02));
        let (a, b) = (&s.session.tracks[0].clips[0], &s.session.tracks[0].clips[1]);
        assert!((a.length - 2.01).abs() < 1e-9 && (a.fade_out - 0.02).abs() < 1e-9);
        assert!(
            (b.start - (4.0 - 0.02)).abs() < 1e-9
                && (b.offset - 0.99).abs() < 1e-9
                && (b.fade_in - 0.02).abs() < 1e-9
        );
    }

    #[test]
    fn a_crossfade_keeps_each_clips_fades_within_it() {
        let mut s = Studio::empty(std::env::temp_dir());
        let mut t = Track::new(1, Kind::Audio, String::new());
        // `a` is all fade-in already; the crossfade's fade-out must not push the two past its length.
        let clip = |id, start, offset, fade_in, fade_out| Clip {
            id,
            name: String::new(),
            file: "f.wav".into(),
            start,
            offset,
            length: 2.0,
            gain_db: 0.0,
            fade_in,
            fade_out,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        t.clips = vec![clip(1, 0.0, 0.0, 2.0, 0.0), clip(2, 4.0, 1.0, 0.0, 2.0)].into();
        s.session.tracks = vec![t].into();
        assert!(s.crossfade(1, 0.02));
        for c in &s.session.tracks[0].clips {
            assert!(
                c.fade_in + c.fade_out <= c.length + 1e-12,
                "clip {}: {} + {} > {}",
                c.id,
                c.fade_in,
                c.fade_out,
                c.length
            );
        }
    }
}
