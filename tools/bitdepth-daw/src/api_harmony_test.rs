//! The harmony routes end to end through the API's dispatch: what an
//! agent or the bloom-mcp tools send, and what comes back.

use crate::api::dispatch;
use crate::session::{Kind, Note, Track};
use crate::studio::test_shared;

fn call(
    st: &crate::studio::Shared,
    method: &str,
    target: &str,
    body: &[u8],
) -> (&'static str, serde_json::Value) {
    let (status, _, text) = dispatch(st, method, target, body);
    let v = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{target}: {e}: {text}"));
    (status, v)
}

fn ok(st: &crate::studio::Shared, method: &str, target: &str) -> serde_json::Value {
    let (status, v) = call(st, method, target, &[]);
    assert_eq!(status, "200 OK", "{target}: {v}");
    v
}

#[test]
fn the_demo_progression_is_set_read_and_undone() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    ok(&st, "POST", "/api/harmony/key?beat=0&key=D+minor");
    for (beat, name) in [(0, "Dm7"), (4, "G7"), (8, "Cmaj7"), (12, "A7b9")] {
        ok(
            &st,
            "POST",
            &format!("/api/harmony/chord?beat={beat}&name={name}"),
        );
    }
    let v = ok(&st, "GET", "/api/harmony?beat=13");
    assert_eq!(v["keys"][0]["key"], "D minor");
    assert_eq!(
        v["keys"][0]["scale"],
        serde_json::json!(["C", "D", "E", "F", "G", "A", "Bb"])
    );
    assert_eq!(v["chords"].as_array().unwrap().len(), 4);
    assert_eq!(v["at"]["chord"]["chord"], "A7b9");
    assert_eq!(
        v["at"]["chord"]["tones"],
        serde_json::json!(["C#", "E", "G", "A", "Bb"])
    );
    let state = ok(&st, "GET", "/api/state");
    assert_eq!(
        state["harmony"]["chords"][1],
        serde_json::json!({"beat": 4.0, "chord": "G7"})
    );

    ok(&st, "POST", "/api/undo");
    let v = ok(&st, "GET", "/api/harmony");
    assert_eq!(
        v["chords"].as_array().unwrap().len(),
        3,
        "one chord, one step"
    );
}

#[test]
fn names_with_sharps_and_slashes_survive_the_query_and_bad_ones_are_refused() {
    let st = test_shared(vec![]);
    let v = ok(&st, "POST", "/api/harmony/chord?beat=2&name=F%23m7b5%2FC");
    assert_eq!(v["chords"][0]["chord"], "F#m7b5/C");
    let v = ok(&st, "POST", "/api/harmony/chord?beat=6&name=N.C.");
    assert_eq!(v["chords"][1]["chord"], "N.C.");

    let (status, v) = call(&st, "POST", "/api/harmony/chord?beat=4&name=H7", &[]);
    assert_eq!(status, "400 Bad Request");
    assert!(v["error"].as_str().unwrap().contains("H7"), "{v}");
    let (status, _) = call(&st, "POST", "/api/harmony/chord?beat=-1&name=C", &[]);
    assert_eq!(status, "400 Bad Request");
    let (status, _) = call(&st, "POST", "/api/harmony/chord?name=C", &[]);
    assert_eq!(status, "400 Bad Request");
    let (status, _) = call(&st, "POST", "/api/harmony/remove?beat=99&what=chord", &[]);
    assert_eq!(status, "409 Conflict");
    let (status, _) = call(&st, "POST", "/api/harmony/remove?beat=2&what=bass", &[]);
    assert_eq!(status, "400 Bad Request");
    ok(&st, "POST", "/api/harmony/remove?beat=2&what=chord");
    assert_eq!(
        ok(&st, "GET", "/api/harmony")["chords"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn parse_answers_tones_or_where_the_name_goes_wrong() {
    let st = test_shared(vec![]);
    let v = ok(&st, "GET", "/api/harmony/parse?name=Bbmaj7%2FF");
    assert_eq!(v["root"], "Bb");
    assert_eq!(v["bass"], "F");
    assert_eq!(v["tones"], serde_json::json!(["D", "F", "A", "Bb"]));
    let v = ok(&st, "GET", "/api/harmony/parse?key=E+phrygian");
    assert_eq!(
        v["scale"],
        serde_json::json!(["C", "D", "E", "F", "G", "A", "B"])
    );
    let (status, v) = call(&st, "GET", "/api/harmony/parse?name=C13x", &[]);
    assert_eq!(status, "400 Bad Request");
    assert!(v["error"].as_str().unwrap().contains("byte 3"), "{v}");
}

#[test]
fn the_whole_track_is_replaced_from_json_or_refused_whole() {
    let st = test_shared(vec![]);
    let body = br#"{"keys": [{"beat": 0, "key": "G major"}], "chords": [{"beat": 0, "chord": "G"}, {"beat": 4, "chord": "Em7"}]}"#;
    let (status, v) = call(&st, "POST", "/api/harmony", body);
    assert_eq!(status, "200 OK", "{v}");
    assert_eq!(v["chords"][1]["chord"], "Em7");
    let (status, v) = call(
        &st,
        "POST",
        "/api/harmony",
        br#"{"chords": [{"beat": 0, "chord": "Gx"}]}"#,
    );
    assert_eq!(status, "400 Bad Request");
    assert!(v["error"].as_str().unwrap().contains("beat 0"), "{v}");
    assert_eq!(
        ok(&st, "GET", "/api/harmony")["chords"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "nothing changed"
    );
}

#[test]
fn detect_proposes_then_applies() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    let mut notes = Vec::new();
    for (b, ks) in [
        (0.0, [36, 60, 64, 67]),
        (4.0, [41, 60, 65, 69]),
        (8.0, [43, 59, 62, 67]),
        (12.0, [36, 60, 64, 67]),
    ] {
        notes.extend(ks.map(|k| Note::new(b, 4.0, k, 0.8)));
    }
    let clip = crate::studio::add_midi_clip(&st, 1, 0.0, 16.0, notes).unwrap();
    let v = ok(&st, "POST", &format!("/api/harmony/detect?clip={clip}"));
    assert_eq!(v["key"], "C major");
    assert_eq!(v["applied"], false);
    let names: Vec<&str> = v["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["chord"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["C", "F", "G", "C"]);
    assert!(ok(&st, "GET", "/api/harmony")["chords"]
        .as_array()
        .unwrap()
        .is_empty());
    let v = ok(
        &st,
        "POST",
        &format!("/api/harmony/detect?clip={clip}&apply=yes&grid=2"),
    );
    assert_eq!(v["harmony"]["chords"][1]["chord"], "F");
    assert_eq!(v["harmony"]["keys"][0]["key"], "C major");
    let (status, _) = call(&st, "POST", "/api/harmony/detect?clip=77", &[]);
    assert_eq!(status, "409 Conflict");
    let (status, _) = call(
        &st,
        "POST",
        &format!("/api/harmony/detect?clip={clip}&grid=0"),
        &[],
    );
    assert_eq!(status, "400 Bad Request");
}
