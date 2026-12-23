//! Where a render listens: the points of the session graph a render
//! records, each through its own [`Capture`] sink. The graph builder
//! asks for a tap at each point it passes; only the wanted ones are made.

use bitdepth_engine::{GraphDesc, NodeId};

use super::capture::Capture;
use super::spool::Recording;

/// A point in the session graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    /// The mixdown: Main after its fader.
    Main,
    /// Main bus sum before the master strip, fader and limiter.
    MainDry,
    /// A track's output after its fader and pan (its dry stem).
    Stem(u32),
    /// A track after its plugin chain, before its fader (bounce and freeze).
    Chain(u32),
}

/// A tap in the render graph: its point, node and recording.
pub struct Tap {
    pub point: Point,
    pub node: NodeId,
    pub rec: Recording,
}

/// The taps one render wants, and the ones the graph has made.
pub struct Taps {
    want: Vec<Point>,
    pub made: Vec<Tap>,
}

/// Capture nodes' ids: their own range, apart from the session's.
fn node(index: usize) -> NodeId {
    NodeId(0xA000_0000_0000_0000 | index as u64)
}

impl Taps {
    /// Taps at `want`.
    pub fn new(want: Vec<Point>) -> Taps {
        Taps {
            want,
            made: Vec::new(),
        }
    }

    /// Whether the render records `point`.
    pub fn wants(&self, point: Point) -> bool {
        self.want.contains(&point)
    }

    /// Record the stereo output of `from` if `point` is wanted.
    pub fn tap(&mut self, g: &mut GraphDesc, point: Point, from: NodeId) {
        if !self.want.contains(&point) || self.made.iter().any(|t| t.point == point) {
            return;
        }
        let id = node(self.made.len());
        let (capture, rec) = Capture::new();
        g.add(id, 2, 0, capture).connect(from, id);
        self.made.push(Tap {
            point,
            node: id,
            rec,
        });
    }
}
