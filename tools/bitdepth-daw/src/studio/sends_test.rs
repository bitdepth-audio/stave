//! A send raised from off joins the graph and is heard; undo, redo and a
//! fresh load of the same session give the same graph.

use super::effects_test::open_studio;
use super::*;
use crate::automation::Param;
use crate::projects;
use stave_host::wav;

/// Half a second of playback; the peak the return's meter saw in it.
fn return_peak(st: &Shared, ret: u32) -> f32 {
    let mut s = lock(st);
    let rig = s.rig.as_mut().unwrap();
    let mut engine = rig.lend().unwrap();
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    rig.track_peak(ret, false);
    for _ in 0..192 {
        engine.process(&[], &mut [&mut left, &mut right], 128);
    }
    rig.restore(engine);
    rig.track_peak(ret, false)
}

/// Whether the return comes to be heard. The clip streams from disk, so
/// its first chunks may load a moment after playback starts.
fn heard(st: &Shared, ret: u32) -> bool {
    (0..100).any(|_| {
        let loud = return_peak(st, ret) > 0.01;
        if !loud {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        loud
    })
}

/// Whether the graph has the send, and how many nodes it has.
fn graph_of(st: &Shared, track: u32, ret: u32) -> (bool, usize) {
    let s = lock(st);
    let rig = s.rig.as_ref().unwrap();
    (rig.has_send(track, ret), rig.nodes())
}

#[test]
fn a_send_raised_from_off_joins_the_graph_and_is_heard_and_undo_redo_and_reload_agree() {
    let dir = projects::scratch("sends-from-off");
    let source = dir.join("tone.wav");
    let tone: Vec<f32> = (0..480_000)
        .map(|i| 0.1 * (i as f32 * std::f32::consts::TAU / 128.0).sin())
        .collect();
    wav::write(
        &source,
        &wav::Audio {
            sample_rate: 48_000,
            channels: vec![tone],
        },
    )
    .unwrap();
    let st = open_studio(&dir);
    let guitar = new_track(&st, Kind::Audio);
    let ret = new_track(&st, Kind::Return);
    import(&st, &source, Some(guitar), 0.0).unwrap();
    start_play(&st).unwrap();

    let (has, off_nodes) = graph_of(&st, guitar, ret);
    assert!(!has, "a send that is off is not in the graph");
    assert_eq!(return_peak(&st, ret), 0.0);

    set_param(&st, guitar, Param::Send(ret), 0.8).unwrap();
    assert_eq!(graph_of(&st, guitar, ret), (true, off_nodes + 1));
    assert!(heard(&st, ret), "the raised send is not heard");

    // Undo takes the send out again, redo puts it back.
    undo(&st);
    assert_eq!(graph_of(&st, guitar, ret), (false, off_nodes));
    assert_eq!(return_peak(&st, ret), 0.0);
    redo(&st);
    assert_eq!(graph_of(&st, guitar, ret), (true, off_nodes + 1));
    assert!(heard(&st, ret), "the send put back is not heard");

    // The same session loaded afresh builds the same graph.
    let session = lock(&st).session.clone();
    let fresh = {
        let mut studio = Studio::empty(dir.join("again"));
        studio.media = lock(&st).media.clone();
        studio.adopt(session);
        studio.attach(Rig::without_stream().unwrap());
        Arc::new(Mutex::new(studio))
    };
    assert_eq!(graph_of(&fresh, guitar, ret), (true, off_nodes + 1));

    // Lowered to off, the node stays (silent) until the next rebuild.
    set_param(&st, guitar, Param::Send(ret), 0.0).unwrap();
    assert_eq!(graph_of(&st, guitar, ret), (true, off_nodes + 1));
    return_peak(&st, ret);
    // The fader's glide to zero is still running out, far below hearing.
    assert!(return_peak(&st, ret) < 1e-6, "a send at off is silent");
    lock(&st).rebuild();
    assert_eq!(graph_of(&st, guitar, ret), (false, off_nodes));

    // An envelope on a send that is off puts it in the graph as well.
    {
        let mut s = lock(&st);
        let track = s.session.tracks.iter_mut().find(|t| t.id == guitar);
        track.unwrap().envelope_mut(Param::Send(ret));
        s.publish();
    }
    assert_eq!(graph_of(&st, guitar, ret), (true, off_nodes + 1));
}
