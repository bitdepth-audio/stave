//! Templates: projects new ones start from. Each is a project folder in
//! `~/Music/Bitdepth/Templates/<name>/` ("Save as Template" writes one).
//! "Default" is built in — four audio tracks on this rig's inputs and two
//! returns — unless a saved template of that name replaces it.

use std::path::Path;

use crate::prefs::IoSetup;
use crate::session::{Kind, Session, Track, SESSION};

pub const DEFAULT: &str = "Default";
/// Audio tracks in the built-in template.
const AUDIO_TRACKS: usize = 4;
/// Returns in the built-in template (A and B, as in Ableton).
const RETURNS: usize = 2;

/// The templates to offer: "Default" first, then the saved ones by name.
pub fn list(dir: &Path) -> Vec<String> {
    let mut saved: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(SESSION).is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| n != DEFAULT)
        .collect();
    saved.sort_by_key(|n| n.to_lowercase());
    std::iter::once(DEFAULT.to_string()).chain(saved).collect()
}

/// The built-in template: audio tracks on the rig's inputs in turn (the
/// first one armed, so Record just works) and the returns.
pub fn default(io: &IoSetup) -> Session {
    let mut tracks = Vec::new();
    for i in 0..AUDIO_TRACKS {
        let mut t = Track::new(i as u32 + 1, Kind::Audio, format!("Audio {}", i + 1));
        t.input = (!io.inputs.is_empty()).then(|| io.inputs[i % io.inputs.len()].name.clone());
        t.arm = i == 0;
        tracks.push(t);
    }
    for i in 0..RETURNS {
        tracks.push(Track::new(
            (AUDIO_TRACKS + i) as u32 + 1,
            Kind::Return,
            "Return".into(),
        ));
    }
    Session {
        next: tracks.len() as u32 + 1,
        tracks: tracks.into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::Port;

    #[test]
    fn the_default_template_has_four_audio_tracks_on_the_inputs_and_two_returns() {
        let io = IoSetup {
            inputs: vec![
                Port {
                    name: "In 1 + 2".into(),
                    channels: vec![0, 1],
                },
                Port {
                    name: "In 3".into(),
                    channels: vec![2],
                },
            ],
            ..Default::default()
        };
        let f = default(&io);
        let kinds: Vec<Kind> = f.tracks.iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::Audio,
                Kind::Audio,
                Kind::Audio,
                Kind::Audio,
                Kind::Return,
                Kind::Return
            ]
        );
        let inputs: Vec<Option<&str>> = f
            .tracks
            .iter()
            .take(4)
            .map(|t| t.input.as_deref())
            .collect();
        assert_eq!(
            inputs,
            [
                Some("In 1 + 2"),
                Some("In 3"),
                Some("In 1 + 2"),
                Some("In 3")
            ]
        );
        assert_eq!(f.next, 7);
        assert!(f.tracks[0].arm && !f.tracks[1].arm);
    }

    #[test]
    fn default_comes_first_then_saved_templates_by_name() {
        let dir = crate::projects::scratch("templates");
        for n in ["vocals", "Band", "Default"] {
            std::fs::create_dir_all(dir.join(n)).unwrap();
            std::fs::write(dir.join(n).join(SESSION), b"{}").unwrap();
        }
        std::fs::create_dir_all(dir.join("not a template")).unwrap();
        assert_eq!(list(&dir), ["Default", "Band", "vocals"]);
    }
}
