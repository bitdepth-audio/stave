//! The engine's trouble reaches the user: `poll` makes it the studio's
//! standing error. No audio stream is opened.

use super::*;
use crate::rig::engine_trouble_tests::{render, Breaks};

#[test]
fn a_processor_that_breaks_becomes_the_studios_error() {
    let dir = std::env::temp_dir().join(format!("bitdepth-trouble-{}", std::process::id()));
    let mut studio = Studio::empty(dir);
    let vocal: Track =
        serde_json::from_value(serde_json::json!({"id": 3, "name": "Vocal", "kind": Kind::Audio}))
            .unwrap();
    studio.session.tracks = vec![vocal].into();
    studio.attach(Rig::without_stream().unwrap());
    let st: Shared = Arc::new(Mutex::new(studio));
    let play = |blocks: usize| {
        let mut s = lock(&st);
        let rig = s.rig.as_mut().unwrap();
        (0..blocks).for_each(|_| drop(render(rig)));
    };
    // One of the track's own nodes puts out a NaN, then panics.
    let breaks = Breaks {
        first: Some(f32::NAN),
    };
    lock(&st)
        .rig
        .as_mut()
        .unwrap()
        .play_only(graph::fader(3), breaks);
    play(1);
    poll(&st);
    assert_eq!(
        snapshot(&st).error.as_deref(),
        Some("Vocal put out a signal that is not a number, so it was silenced for a moment")
    );
    play(1);
    poll(&st);
    assert_eq!(
        snapshot(&st).error.as_deref(),
        Some("Vocal crashed, so the sound is off: remove it to bring the sound back")
    );
}
