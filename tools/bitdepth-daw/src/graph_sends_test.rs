//! A send that is off and has no envelope is not in the graph, and the
//! graph without it plays the same bits.

use std::collections::{HashMap, HashSet};

use bitdepth_engine::{Engine, EngineConfig, NodeId, TransportCommand};

use crate::automation::{Bp, Envelope, Param};
use crate::graph::{self, Build};
use crate::prefs::{IoSetup, Port};
use crate::session::{Kind, Monitor, Track};

const BLOCK: usize = 64;
const RATE: f64 = 44_100.0;
/// Three and a half beats at 120 bpm: through the automated send's zero.
const BLOCKS: usize = 1_206;
const RETURNS: [u32; 2] = [10, 11];

/// Three tracks hearing the device's inputs and two returns (the second
/// pre-fader). Track 1 sends to both at a level; track 2's sends are off;
/// track 3's send to the first return is automated down to off and back;
/// the first return sends on to the second. `kept` gives every send that
/// is off an empty envelope, which keeps its node: the graph as it was
/// when every track had a send into every return.
fn session(kept: bool) -> Vec<Track> {
    let mut tracks: Vec<Track> = (1..=3)
        .map(|id| {
            let mut t = Track::new(id, Kind::Audio, format!("Track {id}"));
            t.input = Some(if id == 2 { "B" } else { "A" }.into());
            t.monitor = Monitor::In;
            t.pan = id as f32 * 0.25 - 0.5;
            t
        })
        .collect();
    tracks[0].sends.insert(RETURNS[0], -6.0);
    tracks[0].sends.insert(RETURNS[1], -12.0);
    tracks[2].automation.push(Envelope {
        param: Param::Send(RETURNS[0]),
        points: [(0.0, 0.6), (1.0, 0.0), (2.0, 0.0), (3.0, 0.8)]
            .map(|(beat, value)| Bp {
                beat,
                value,
                curve: 0.0,
            })
            .to_vec(),
        enabled: true,
    });
    for (i, id) in RETURNS.into_iter().enumerate() {
        let mut r = Track::new(id, Kind::Return, format!("Return {id}"));
        r.pre = i == 1;
        tracks.push(r);
    }
    tracks[3].sends.insert(RETURNS[1], -3.0);
    if kept {
        for t in &mut tracks {
            for ret in RETURNS {
                let send = Param::Send(ret);
                if t.send_db(ret) <= -70.0 && t.envelope(send).is_none() {
                    t.automation.push(Envelope::new(send));
                }
            }
        }
    }
    tracks
}

/// What a session played: every output sample and every meter's reading
/// after each block, as bits, and how many nodes and sends its graph had.
struct Played {
    bits: Vec<u32>,
    /// Blocks in which a track's meter tap and the engine's own meter of
    /// the fader before it read different numbers.
    meters_apart: usize,
    /// The largest reading of a meter tap.
    loudest: f32,
    nodes: usize,
    sends: usize,
}

fn play(tracks: &[Track]) -> Played {
    let io = IoSetup {
        inputs: vec![
            Port {
                name: "A".into(),
                channels: vec![0],
            },
            Port {
                name: "B".into(),
                channels: vec![1],
            },
        ],
        outputs: vec![],
        main: vec![0, 1],
    };
    let media = crate::media::Library::default();
    let (mut ids, mut meters, mut lanes) = (Default::default(), HashMap::new(), HashMap::new());
    let graph = Build {
        skip: &HashSet::new(),
        tracks,
        main_db: 0.,
        input_channels: 2,
        output_channels: 2,
        io: &io,
        round_trip: 0,
        scan: None,
        probing: false,
        probe: None,
        plugins: &mut HashMap::new(),
        sample_rate: RATE,
        metronome: (false, 4, 4),
        media: &media,
        tempo: 120.,
        take: None,
        playback: false,
        running: &HashSet::new(),
        ids: &mut ids,
        meters: &mut meters,
        lanes: &mut lanes,
        strips: None,
        taps: None,
    }
    .graph_with_strip(Default::default(), None);
    let nodes = graph.nodes.len();
    // The envelopes, as the rig publishes them.
    let mut sends = 0;
    for t in tracks {
        for ret in RETURNS {
            let Some(id) = ids.send(t.id, ret) else {
                continue;
            };
            sends += 1;
            let lane = lanes.get_mut(&(id, 0)).expect("a send has a lane");
            match t.envelope(Param::Send(ret)) {
                Some(e) => {
                    lane.publish(&e.engine_points()).unwrap();
                    lane.set_active(e.plays());
                }
                None => lane.set_active(false),
            }
        }
        for slot in 0..2 {
            lanes[&(graph::fader(t.id), slot)].set_active(false);
        }
    }
    let (mut handle, mut engine) = Engine::new(EngineConfig::new(RATE, BLOCK));
    handle.submit(graph).unwrap();
    handle.transport(TransportCommand::Play);
    let mut metered: Vec<NodeId> = tracks.iter().map(|t| graph::meter(t.id)).collect();
    metered.push(graph::MAIN_METER);
    let (mut in_l, mut in_r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let (mut out_l, mut out_r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let engine_meter = |t: &Track| handle.layout().meter(graph::fader(t.id)).unwrap().clone();
    let faders: Vec<_> = tracks.iter().map(engine_meter).collect();
    let (mut bits, mut meters_apart, mut loudest) = (Vec::new(), 0, 0.0f32);
    for block in 0..BLOCKS {
        for i in 0..BLOCK {
            let at = (block * BLOCK + i) as f32;
            in_l[i] = (at * 0.031).sin() * 0.4;
            in_r[i] = (at * 0.047).sin() * 0.21;
        }
        engine.process(&[&in_l, &in_r], &mut [&mut out_l, &mut out_r], BLOCK);
        bits.extend(out_l.iter().chain(&out_r).map(|x| x.to_bits()));
        for (id, fader) in metered.iter().zip(&faders) {
            let tap = meters[id].take();
            meters_apart += usize::from(tap.to_bits() != fader.take().to_bits());
            loudest = loudest.max(tap);
            bits.push(tap.to_bits());
        }
        bits.push(meters[&graph::MAIN_METER].take().to_bits());
    }
    Played {
        bits,
        meters_apart,
        loudest,
        nodes,
        sends,
    }
}

#[test]
fn a_send_that_is_off_makes_no_node_and_changes_no_bit_of_the_output_or_a_meter() {
    let (without, with) = (play(&session(false)), play(&session(true)));
    // On: track 1 into both returns and the first return into the second.
    // Automated: track 3 into the first. Off: track 2 into both and
    // track 3 into the second.
    assert_eq!((without.sends, with.sends), (4, 7));
    assert_eq!(with.nodes - without.nodes, 3);
    assert!(
        without.bits.iter().any(|&b| f32::from_bits(b) > 0.05),
        "the session is heard"
    );
    assert!(
        without.bits == with.bits,
        "a bit of the output or of a meter differs"
    );
}

/// A track's meter tap reads, block for block, the peak the engine
/// already records for the fader it follows: the same buffers, the same
/// largest sample.
#[test]
fn a_track_meter_tap_reads_what_the_engine_records_for_its_fader() {
    let played = play(&session(false));
    assert!(played.loudest > 0.05, "the meters moved");
    assert_eq!(played.meters_apart, 0);
}

#[test]
fn the_graph_makes_the_wired_sends_in_send_order() {
    let tracks = session(false);
    assert_eq!(
        graph::sends(&tracks),
        [
            (1, 10, false),
            (1, 11, true),
            (3, 10, false),
            (10, 11, true)
        ]
    );
    assert!(
        graph::send_wired(&tracks[2], 10),
        "automated, whatever its value"
    );
    assert!(!graph::send_wired(&tracks[2], 11));
    assert!(!graph::send_wired(&tracks[1], 10));
}
