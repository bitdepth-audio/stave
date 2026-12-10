//! The benchmark graph matrix.

use bitdepth_engine::automation::LaneWriter;
use bitdepth_engine::{GraphDesc, NodeId};

use crate::fan::FanNode;
use crate::session::Session;
use crate::spin::SpinNode;

/// One graph shape of the matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `n` independent tracks (two 5 µs nodes each) into a 10 µs master.
    Wide(usize),
    /// One chain of 20 nodes at 30 µs.
    Deep,
    /// One 600 µs synth plus 63 tracks at 20 µs into a master.
    Skewed,
    /// 32 tracks (2 × 5 µs) sending to master and to one of 4 buses (20 µs).
    Bus,
    /// One node fanning out 8 pool tasks of 60 µs, into a 10 µs master.
    Fan,
    /// 4 such fanning nodes in parallel: busy workers fanning out at once.
    FanWide,
    /// A Bloom-shaped session of `n` tracks ([`Session`]): loaded with
    /// inserts of [`LIGHT`] and [`HEAVY`] stages, or bare (every insert a
    /// copy, so what is measured is the engine).
    Session { tracks: usize, loaded: bool },
    /// A bare session of `n` tracks whose clips all run a [`BURST`] in
    /// the block each beat starts in: notes starting together, next to
    /// nothing between them and one block a beat whose work, spread over
    /// the pool, all lands on one thread when the pool is asleep.
    Beat(usize),
}

/// One-pole stages of a light insert: about 2.7 µs a 64-frame block on an M1.
const LIGHT: usize = 8;
/// One-pole stages of a heavy insert: about 64 µs a 64-frame block.
const HEAVY: usize = 192;
/// One-pole stages of a [`Shape::Beat`] clip's burst: 16 of them take
/// about 45% of the period on one M1 core, 12 to 14% spread over four.
const BURST: usize = 32;

impl Shape {
    pub const ALL: [Shape; 13] = [
        Shape::Wide(64),
        Shape::Wide(128),
        Shape::Wide(256),
        Shape::Deep,
        Shape::Skewed,
        Shape::Bus,
        Shape::Fan,
        Shape::FanWide,
        Shape::Session {
            tracks: 32,
            loaded: true,
        },
        Shape::Session {
            tracks: 64,
            loaded: true,
        },
        Shape::Session {
            tracks: 32,
            loaded: false,
        },
        Shape::Session {
            tracks: 64,
            loaded: false,
        },
        Shape::Beat(16),
    ];

    pub fn name(self) -> String {
        match self {
            Shape::Wide(n) => format!("wide{n}"),
            Shape::Deep => "deep".into(),
            Shape::Skewed => "skewed".into(),
            Shape::Bus => "bus".into(),
            Shape::Fan => "fan".into(),
            Shape::FanWide => "fanwide".into(),
            Shape::Session {
                tracks,
                loaded: true,
            } => format!("session{tracks}"),
            Shape::Session {
                tracks,
                loaded: false,
            } => format!("bare{tracks}"),
            Shape::Beat(n) => format!("beat{n}"),
        }
    }

    /// Build the graph, and the writers of its automation lanes. Node 1
    /// is the master and the output.
    pub fn build(self) -> (GraphDesc, Vec<LaneWriter>) {
        if let Shape::Session { tracks, loaded } = self {
            let (light, heavy) = if loaded { (LIGHT, HEAVY) } else { (0, 0) };
            return Session::new(tracks, light, heavy).build();
        }
        if let Shape::Beat(tracks) = self {
            let mut s = Session::new(tracks, 0, 0);
            s.burst = BURST;
            return s.build();
        }
        let mut g = GraphDesc::new();
        let master = NodeId(1);
        let mut next = 10u64;
        let mut id = || {
            next += 1;
            NodeId(next)
        };
        let mut track = |g: &mut GraphDesc, first_us: u64, second_us: Option<u64>| -> NodeId {
            let a = id();
            g.add(a, 0, 2, SpinNode::us(first_us));
            let Some(us) = second_us else { return a };
            let b = id();
            g.add(b, 2, 2, SpinNode::us(us)).connect(a, b);
            b
        };
        match self {
            Shape::Wide(n) => {
                for _ in 0..n {
                    let t = track(&mut g, 5, Some(5));
                    g.connect(t, master);
                }
                g.add(master, 2, 2, SpinNode::us(10));
            }
            Shape::Deep => {
                let mut prev = track(&mut g, 30, None);
                for _ in 0..18 {
                    let t = NodeId(prev.0 + 1000);
                    g.add(t, 2, 2, SpinNode::us(30)).connect(prev, t);
                    prev = t;
                }
                g.add(master, 2, 2, SpinNode::us(30)).connect(prev, master);
            }
            Shape::Skewed => {
                let synth = track(&mut g, 600, None);
                g.connect(synth, master);
                for _ in 0..63 {
                    let t = track(&mut g, 20, None);
                    g.connect(t, master);
                }
                g.add(master, 2, 2, SpinNode::us(10));
            }
            Shape::Bus => {
                let buses: Vec<NodeId> = (0..4).map(|k| NodeId(2 + k)).collect();
                for &b in &buses {
                    g.add(b, 2, 2, SpinNode::us(20)).connect(b, master);
                }
                for t in 0..32 {
                    let tr = track(&mut g, 5, Some(5));
                    g.connect(tr, master).connect(tr, buses[t % 4]);
                }
                g.add(master, 2, 2, SpinNode::us(10));
            }
            Shape::Fan | Shape::FanWide => {
                let n = if self == Shape::Fan { 1 } else { 4 };
                for _ in 0..n {
                    let f = id();
                    g.add(f, 0, 2, FanNode::new(8, 60)).connect(f, master);
                }
                g.add(master, 2, 2, SpinNode::us(10));
            }
            Shape::Session { .. } | Shape::Beat(_) => unreachable!("built above"),
        }
        g.set_output(master);
        (g, Vec::new())
    }
}
