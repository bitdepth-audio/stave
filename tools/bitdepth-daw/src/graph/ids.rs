//! The ids of the session graph's nodes: fixed for a node that is one
//! per track, allocated for a node built from more than its track.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bitdepth_engine::NodeId;

use crate::processors::Region;
use crate::session::PluginInput;

pub const INPUT: NodeId = NodeId(1);
pub const INPUT_METER: NodeId = NodeId(3);
pub const MAIN: NodeId = NodeId(4);
pub const MAIN_METER: NodeId = NodeId(5);
pub const METRONOME: NodeId = NodeId(6);
/// The device output bus (every output channel).
pub const OUTPUT: NodeId = NodeId(7);
pub const SCANNER: NodeId = NodeId(8);
pub const PROBE: NodeId = NodeId(9);

/// The track half of the session's own nodes: the constants above, and
/// Main's mix and strip. Tracks count up from 1 (`Session::next`).
const MAIN_TRACK: u32 = 0;

/// What a fixed node is to its track: the low half of its id. Main has a
/// mix and a strip, above the numbers the session's own nodes take (1 to
/// 9, the constants above).
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
enum Role {
    Fader = 1,
    Meter = 2,
    /// Everything before the fader (pre-fader sends tap here).
    Junction = 4,
    /// Main's input mix, ahead of its strip and tuner tap.
    Mix = 11,
    /// The channel strip (EQ and compressor).
    Strip = 12,
}

/// A fixed id: the track in the high half, the role in the low, under
/// the top digits of the plugin (9), capture (a), pair (b) and allocated
/// (c) ranges.
fn node(track: u32, role: Role) -> NodeId {
    NodeId((u64::from(track) << 32) | u64::from(role as u32))
}
/// The track a fixed id is of: 0 for the session's own nodes and for an
/// id of the plugin, capture, pair or allocated range.
pub fn track_of(id: NodeId) -> u32 {
    if id.0 >> 60 >= 9 {
        0
    } else {
        (id.0 >> 32) as u32
    }
}
pub fn fader(track: u32) -> NodeId {
    node(track, Role::Fader)
}
/// The channel strip of a track or of Main.
pub fn strip_node(target: crate::channel_strip::ChannelTarget) -> NodeId {
    node(target.track_id().unwrap_or(MAIN_TRACK), Role::Strip)
}
/// Main's input mix.
pub(super) fn main_mix() -> NodeId {
    node(MAIN_TRACK, Role::Mix)
}
pub fn meter(track: u32) -> NodeId {
    node(track, Role::Meter)
}
/// A plugin insert, by its uid (unique in the session).
pub fn plugin(uid: u32) -> NodeId {
    NodeId(0x9000_0000_0000_0000 | u64::from(uid))
}

pub(super) fn pair_node(input: PluginInput) -> NodeId {
    NodeId(0xb000_0000_0000_0000 | (u64::from(input.bus) << 32) | u64::from(input.insert))
}

/// The track's input junction: everything before its fader (pre-fader
/// sends tap here).
pub(super) fn junction(track: u32) -> NodeId {
    node(track, Role::Junction)
}

/// A node whose processor is built from what its key holds: when any of
/// it changes it is another node, so a fresh processor replaces the old.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Made {
    /// Picks `channels` of the device input for recording and monitoring.
    Pick { track: u32, channels: Vec<usize> },
    /// Places Main on `channels` of the device output.
    MainOut { channels: Vec<usize> },
    /// Places a track on its own output port.
    TrackOut { track: u32, channels: Vec<usize> },
    /// Places a track's hardware insert send on the device output.
    InsertSend { track: u32, channels: Vec<usize> },
    /// The return of a track's hardware insert, delayed by its round trip.
    InsertReturn {
        track: u32,
        channels: Vec<usize>,
        latency: u32,
    },
    /// A track's clips: each region's audio (by address; the running
    /// playlist holds it, so the address names it) and its five times.
    Playlist {
        track: u32,
        regions: Vec<(usize, [u64; 5])>,
    },
    /// The tuner's tap: its feed by address (the running tap holds it).
    PitchTap {
        target: crate::channel_strip::ChannelTarget,
        feed: usize,
        width: usize,
        channels: [usize; 2],
    },
    /// The main safety limiter, by its ceiling's bits.
    Limiter { ceiling_db: u32, rendering: bool },
    /// `track`'s send into return `ret`.
    Send { track: u32, ret: u32 },
    /// `track`'s record tap of take `take` (a new take is a new processor).
    Tap { track: u32, take: u32 },
}

impl Made {
    pub(super) fn playlist(track: u32, regions: &[Region]) -> Made {
        let regions = regions
            .iter()
            .map(|r| {
                (
                    Arc::as_ptr(&r.audio) as usize,
                    [r.start, r.offset, r.len, r.fade_in, r.fade_out],
                )
            })
            .collect();
        Made::Playlist { track, regions }
    }
}

/// The ids of nodes named by what they are built from: a key gets the next number the first time
/// it is asked for and keeps it while its node is in the graph. Numbers
/// are never given twice, so two different nodes never share an id.
#[derive(Default)]
pub struct Ids {
    made: HashMap<Made, NodeId>,
    given: u64,
}

impl Ids {
    /// Allocated ids' own range, apart from the fixed ones.
    const RANGE: u64 = 0xc000_0000_0000_0000;

    pub(super) fn id(&mut self, key: Made) -> NodeId {
        *self.made.entry(key).or_insert_with(|| {
            self.given += 1;
            NodeId(Self::RANGE | self.given)
        })
    }

    /// `track`'s send into return `ret`, if the graph has it.
    pub fn send(&self, track: u32, ret: u32) -> Option<NodeId> {
        self.made.get(&Made::Send { track, ret }).copied()
    }

    /// Forget every key whose node is not in `graph`.
    pub fn retain(&mut self, graph: &HashSet<NodeId>) {
        self.made.retain(|_, id| graph.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_strip::ChannelTarget;
    use crate::graph::Build;
    use crate::prefs::IoSetup;
    use crate::session::{Kind, Track};
    use bitdepth_engine::GraphDesc;

    /// The live graph of `tracks` built over what `running` holds.
    fn graph_of(
        tracks: &[Track],
        io: &IoSetup,
        running: &HashSet<NodeId>,
        ids: &mut Ids,
        strips: Option<&mut HashMap<NodeId, crate::channel_strip::StripControl>>,
    ) -> GraphDesc {
        Build {
            skip: &HashSet::new(),
            tracks,
            main_db: 0.0,
            input_channels: 4,
            output_channels: 4,
            io,
            round_trip: 0,
            scan: None,
            probing: false,
            probe: None,
            plugins: &mut HashMap::new(),
            sample_rate: 48_000.0,
            metronome: (false, 4, 4),
            media: &Default::default(),
            tempo: 120.0,
            take: None,
            playback: false,
            running,
            ids,
            meters: &mut HashMap::new(),
            lanes: &mut HashMap::new(),
            strips,
            taps: None,
        }
        .graph()
    }

    /// The graph of one audio track with a hardware insert returning on
    /// `channels` after `latency` frames, built over what `running` holds.
    fn with_insert_return(
        channels: [usize; 2],
        latency: u32,
        running: &HashSet<NodeId>,
        ids: &mut Ids,
    ) -> GraphDesc {
        let port = |name: &str, channels: &[usize]| crate::prefs::Port {
            name: name.into(),
            channels: channels.to_vec(),
        };
        let io = IoSetup {
            inputs: vec![port("Return", &channels)],
            outputs: vec![port("Send", &[2, 3])],
            main: vec![0, 1],
        };
        let mut t = Track::new(1, Kind::Audio, String::new());
        t.insert = Some(crate::session::HwInsert {
            send: "Send".into(),
            ret: "Return".into(),
            latency,
        });
        graph_of(&[t], &io, running, ids, None)
    }

    /// A slider move reaches a running strip through its control, so the
    /// live graph keeps a running strip only while the rig holds that
    /// control; an offline render's graph plays whatever runs.
    #[test]
    fn a_live_strip_is_kept_only_with_the_control_that_sets_it() {
        let mut t = Track::new(1, Kind::Audio, String::new());
        t.strip.comp = true;
        let io = IoSetup {
            inputs: Vec::new(),
            outputs: Vec::new(),
            main: vec![0, 1],
        };
        let (mut ids, mut strips) = (Ids::default(), HashMap::new());
        let fresh = |g: &GraphDesc| {
            let strip = g
                .nodes
                .iter()
                .find(|n| n.id == strip_node(ChannelTarget::Track(1)))
                .unwrap();
            strip.processor.is_some()
        };
        let first = graph_of(
            std::slice::from_ref(&t),
            &io,
            &HashSet::new(),
            &mut ids,
            Some(&mut strips),
        );
        assert!(fresh(&first) && strips.contains_key(&strip_node(ChannelTarget::Track(1))));
        let running: HashSet<NodeId> = first.nodes.iter().map(|n| n.id).collect();
        let mut again = |strips: Option<&mut HashMap<NodeId, _>>| {
            fresh(&graph_of(
                std::slice::from_ref(&t),
                &io,
                &running,
                &mut ids,
                strips,
            ))
        };
        assert!(!again(Some(&mut strips)), "set through its control");
        assert!(!again(None), "an offline render plays the running strip");
        strips.clear();
        assert!(again(Some(&mut strips)), "nothing could set it: replaced");
        assert!(strips.contains_key(&strip_node(ChannelTarget::Track(1))));
    }

    /// Opening a session whose track 1 returns its insert on other
    /// channels with another latency: the return is a new node with a
    /// fresh processor. (As 24-bit hashes of the channels and latency,
    /// `[0, 1]` at 256 frames and `[0, 2]` at 957 were one id, and the
    /// old return kept running.)
    #[test]
    fn a_node_built_from_other_content_gets_a_fresh_processor() {
        let mut ids = Ids::default();
        let first = with_insert_return([0, 1], 256, &HashSet::new(), &mut ids);
        let running: HashSet<NodeId> = first.nodes.iter().map(|n| n.id).collect();
        ids.retain(&running);
        let second = with_insert_return([0, 2], 957, &running, &mut ids);
        let fresh: Vec<(usize, usize)> = second
            .nodes
            .iter()
            .filter(|n| n.processor.is_some())
            .map(|n| (n.inputs, n.outputs))
            .collect();
        assert_eq!(fresh, vec![(4, 2)], "the return alone is rebuilt");
        let kept: HashSet<NodeId> = second.nodes.iter().map(|n| n.id).collect();
        ids.retain(&kept);
        let third = with_insert_return([0, 2], 957, &kept, &mut ids);
        assert!(
            third.nodes.iter().all(|n| n.processor.is_none()),
            "the same content keeps every processor"
        );
    }

    /// No two fixed nodes share an id: the session's own, Main's mix and
    /// strip, and a track's.
    #[test]
    fn fixed_ids_are_distinct() {
        let fixed = [
            INPUT,
            INPUT_METER,
            MAIN,
            MAIN_METER,
            METRONOME,
            OUTPUT,
            SCANNER,
            PROBE,
            main_mix(),
            strip_node(ChannelTarget::Main),
            fader(1),
            meter(1),
            junction(1),
            strip_node(ChannelTarget::Track(1)),
            fader(2),
        ];
        let distinct: HashSet<NodeId> = fixed.into_iter().collect();
        assert_eq!(distinct.len(), fixed.len());
        // The numbers the graph has always used.
        assert_eq!(main_mix(), NodeId(11));
        assert_eq!(strip_node(ChannelTarget::Main), NodeId(12));
        assert_eq!(strip_node(ChannelTarget::Track(3)), NodeId((3 << 32) | 12));
        assert_eq!(
            [fader(3), meter(3), junction(3)],
            [1, 2, 4].map(|role| NodeId((3 << 32) | role))
        );
    }

    /// An id is never given twice: a key that left the graph and comes
    /// back is a new node, and no other key gets its old number.
    #[test]
    fn allocated_ids_are_never_reused() {
        let mut ids = Ids::default();
        let send = |ret| Made::Send { track: 1, ret };
        let (a, b) = (ids.id(send(2)), ids.id(send(3)));
        assert_ne!(a, b);
        assert_eq!(ids.id(send(2)), a, "a key keeps its id while it is held");
        ids.retain(&HashSet::from([b]));
        assert_eq!(ids.send(1, 2), None);
        let again = ids.id(send(2));
        assert!(again != a && again != b);
    }
}
