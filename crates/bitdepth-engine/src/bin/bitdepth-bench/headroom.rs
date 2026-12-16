//! How much a user can do before a dropout: the largest loaded session
//! that plays a sustained run with no late block at a buffer size, and
//! the smallest buffer a given graph plays at with none.
//!
//! A probe plays its graph on the device clock for the run's seconds
//! and holds when no block was late. One late block can be the machine's
//! (another process took the core), so a probe that fails is played
//! once more and fails only if that run has one too. The sessions are
//! [`Shape::Session`]s: tracks of a clip, two inserts, a strip, a fader
//! and a meter, every insert of fixed arithmetic cost, so a size is the
//! same work on every run and every machine.

use bitdepth_engine::ExecMode;

use crate::graphs::Shape;
use crate::run::{run, Clock};

/// Tracks the search starts from, and the most it tries.
const FIRST: usize = 8;
const MOST: usize = 4096;

/// Whether `shape` at `frames` under `exec` plays `seconds` with no late
/// block, twice in a row if the first try had one.
/// Each try is reported on stderr. A graph whose processor panicked
/// played silence: it does not hold.
fn holds(shape: Shape, frames: usize, exec: ExecMode, seconds: f64) -> bool {
    (0..2).any(|_| {
        let row = run(shape, frames, exec, seconds, Clock::Device);
        let s = row.stats;
        eprintln!(
            "  {} at {frames}: {} blocks, max {:.1}% of the period, {} late{}",
            shape.name(),
            s.blocks,
            s.max * 100.0,
            s.xruns,
            if row.faulted { ", FAULTED" } else { "" }
        );
        s.xruns == 0 && !row.faulted
    })
}

fn session(tracks: usize) -> Shape {
    Shape::Session {
        tracks,
        loaded: true,
    }
}

/// The largest session that holds at `frames`: doubling from [`FIRST`]
/// tracks to the first that does not, then halving the gap until it is
/// at most a sixteenth of what holds (0 when not even one track does).
pub fn tracks(frames: usize, exec: ExecMode, seconds: f64) -> usize {
    let probe = |n| holds(session(n), frames, exec, seconds);
    let (mut ok, mut bad) = (0, FIRST);
    while bad <= MOST && probe(bad) {
        ok = bad;
        bad *= 2;
    }
    if ok == 0 {
        // Below the first size: one track at a time down from it.
        return (1..FIRST).rev().find(|&n| probe(n)).unwrap_or(0);
    }
    while bad - ok > (ok / 16).max(1) {
        let mid = ok + (bad - ok) / 2;
        if probe(mid) {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    ok
}

/// The smallest of `frames` (any order) at which `shape` holds, if any.
pub fn buffer(shape: Shape, frames: &[usize], exec: ExecMode, seconds: f64) -> Option<usize> {
    let mut sizes = frames.to_vec();
    sizes.sort_unstable();
    sizes.into_iter().find(|&f| holds(shape, f, exec, seconds))
}
