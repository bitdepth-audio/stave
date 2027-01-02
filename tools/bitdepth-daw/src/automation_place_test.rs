//! Imported plugin automation waits on its insert by the plugin's stable
//! parameter ID until the loaded plugin says which lane that is
//! (`Insert.automation`, `plugins::place_automation`).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::automation::{Bp, Param};
use crate::plugins::{place_automation, AllLabels, Labels};
use crate::session::{Insert, Kind, Session, Track, MPE_BEND};

const UID: u32 = 7;

fn bp(beat: f64, value: f32) -> Bp {
    Bp {
        beat,
        value,
        curve: 0.0,
    }
}

/// A track whose insert waits with envelopes for parameter IDs 100 and 999.
fn session() -> Session {
    let mut t = Track::new(1, Kind::Audio, "Synth".into());
    t.inserts.push(Insert {
        uid: UID,
        plugin: "/VST3/Synth.vst3".into(),
        stereo_outputs: 1,
        name: "Synth".into(),
        vendor: "Example".into(),
        bypass: false,
        state: Default::default(),
        values: Default::default(),
        automation: BTreeMap::from([
            (100, vec![bp(0.0, 0.25), bp(4.0, 0.75)]),
            (999, vec![bp(0.0, 0.5)]),
        ]),
        mpe_bend: MPE_BEND,
    });
    Session {
        next: UID + 1,
        tracks: vec![t].into(),
        ..Default::default()
    }
}

/// The insert's plugin loaded, listing these stable IDs by index.
fn loaded(ids: &[u32]) -> AllLabels {
    AllLabels::from([(
        UID,
        Arc::new(Labels {
            params: ids.iter().map(|id| format!("P{id}")).collect(),
            param_ids: ids.to_vec(),
            ..Default::default()
        }),
    )])
}

#[test]
fn a_loaded_plugin_places_the_ids_it_lists_on_their_lanes_and_the_rest_wait() {
    let mut s = session();
    assert!(place_automation(&mut s.tracks, &loaded(&[5, 100, 6])));
    let t = &s.tracks[0];
    let lane = Param::Plugin {
        insert: UID,
        index: 1,
    };
    let e = t
        .envelope(lane)
        .expect("ID 100 is the plugin's parameter 1");
    assert_eq!(e.points, vec![bp(0.0, 0.25), bp(4.0, 0.75)]);
    assert!(e.plays());
    assert!(t.lanes.contains(&lane), "a placed envelope shows as a lane");
    assert_eq!(
        t.inserts[0].automation.keys().copied().collect::<Vec<_>>(),
        vec![999],
        "a placed envelope is stored once, by lane; an unknown ID waits"
    );
    assert!(
        !place_automation(&mut s.tracks, &loaded(&[5, 100, 6])),
        "nothing more to place"
    );
}

#[test]
fn nothing_moves_without_the_plugin_loaded_and_tracks_stay_shared() {
    let mut s = session();
    let before = s.tracks.clone();
    assert!(!place_automation(&mut s.tracks, &AllLabels::new()));
    assert!(!place_automation(&mut s.tracks, &loaded(&[1, 2])));
    assert!(s.tracks.same_version(&before));
    assert_eq!(s.tracks[0].inserts[0].automation.len(), 2);
}

#[test]
fn a_lane_that_already_has_an_envelope_keeps_it() {
    let mut s = session();
    let lane = Param::Plugin {
        insert: UID,
        index: 0,
    };
    s.tracks[0].envelope_mut(lane).points = vec![bp(1.0, 1.0)];
    assert!(place_automation(&mut s.tracks, &loaded(&[100])));
    assert_eq!(
        s.tracks[0].envelope(lane).unwrap().points,
        vec![bp(1.0, 1.0)]
    );
    assert!(!s.tracks[0].inserts[0].automation.contains_key(&100));
}

#[test]
fn waiting_automation_survives_save_and_reopen_then_places() {
    let dir = std::env::temp_dir().join(format!("bloom-place-automation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    crate::projects::write(&dir, &session()).unwrap();
    let mut reopened = crate::projects::read(&dir).unwrap();
    assert_eq!(
        reopened.tracks[0].inserts[0].automation,
        session().tracks[0].inserts[0].automation
    );

    // Placed, the next save holds the lane by index and only the unknown ID waiting.
    assert!(place_automation(&mut reopened.tracks, &loaded(&[100])));
    crate::projects::write(&dir, &reopened).unwrap();
    let again = crate::projects::read(&dir).unwrap();
    let t = &again.tracks[0];
    assert!(t
        .envelope(Param::Plugin {
            insert: UID,
            index: 0
        })
        .is_some());
    assert_eq!(
        t.inserts[0].automation.keys().copied().collect::<Vec<_>>(),
        vec![999]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_insert_with_nothing_waiting_saves_no_field() {
    let mut s = session();
    s.tracks[0].inserts[0].automation.clear();
    let text = serde_json::to_string(&s.tracks[0].inserts[0]).unwrap();
    assert!(!text.contains("automation"), "{text}");
}
