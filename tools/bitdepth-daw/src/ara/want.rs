//! What a document should hold, read from the session: the audio tracks
//! that use the plug-in, and their clips in seconds.

use std::sync::Arc;

use crate::media::{Audio, Library};
use crate::session::{Kind, Track, Transport};

/// A track a document mirrors.
#[derive(Clone)]
pub struct WantTrack {
    pub id: u32,
    pub name: String,
    pub order: i32,
    pub clips: Vec<WantClip>,
}

/// A clip as a playback region: seconds throughout.
#[derive(Clone)]
pub struct WantClip {
    pub id: u32,
    pub name: String,
    /// The file, relative to the project folder (the source's identity).
    pub file: String,
    pub audio: Arc<Audio>,
    pub rate: f64,
    /// Song seconds where the clip starts.
    pub start: f64,
    /// File seconds where the clip's audio starts.
    pub offset: f64,
    pub length: f64,
}

/// Whether `t` can host an ARA plug-in: an audio track that plays its
/// clips (a frozen track plays its freeze instead).
pub fn eligible(t: &Track) -> bool {
    t.kind == Kind::Audio && t.frozen.is_none()
}

/// The tracks among `tracks` that `uses` says use the plug-in, with every
/// clip whose file is loaded and whole (a sparse freeze file is not).
pub fn tracks(
    tracks: &[Track],
    media: &Library,
    transport: &Transport,
    uses: impl Fn(&Track) -> bool,
) -> Vec<WantTrack> {
    tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| eligible(t) && uses(t))
        .map(|(order, t)| WantTrack {
            id: t.id,
            name: t.name.clone(),
            order: order as i32,
            clips: t
                .clips
                .iter()
                .filter(|c| !c.file.is_empty() && c.length > 0.0)
                .filter_map(|c| {
                    let m = media.get(&c.file)?;
                    if m.spans.is_some() || m.audio.frames() == 0 {
                        return None;
                    }
                    Some(WantClip {
                        id: c.id,
                        name: c.name.clone(),
                        file: c.file.clone(),
                        audio: Arc::clone(&m.audio),
                        rate: f64::from(m.rate),
                        start: transport.seconds(c.start),
                        offset: c.offset.max(0.0),
                        length: c.length,
                    })
                })
                .collect(),
        })
        .collect()
}
