//! Command-line options.

use crate::graphs::Shape;
use crate::run::Clock;

/// What to run.
pub struct Args {
    /// Measured seconds per configuration.
    pub seconds: f64,
    pub json: bool,
    pub frames: Vec<usize>,
    pub shapes: Vec<Shape>,
    /// Worker counts: 0 is the serial executor, `n` the parallel one on
    /// `n` threads.
    pub workers: Vec<usize>,
    pub clock: Clock,
    /// For each worker count: every block on the pool, the pool only
    /// when blocks need it (what Bloom runs), or both.
    pub pools: Vec<Pool>,
    /// Search for headroom instead of running the matrix ([`crate::headroom`]).
    pub headroom: bool,
}

/// How a parallel engine uses its pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool {
    Always,
    Auto,
}

const USAGE: &str = "bitdepth-bench [--headroom] [--seconds S] [--json] [--frames 32,64,128] [--graphs wide64,wide128,wide256,deep,skewed,bus,fan,fanwide,session32,session64,bare32,bare64,beat16] [--workers 0,1,2,4,max] [--clock device|free] [--pool auto|always|both]
  --workers 0 is the serial executor; --clock free runs blocks back to back
  --headroom: per buffer size the most tracks of a loaded session that play --seconds with no
  late block, and per graph the smallest of --frames it plays at with none";

fn list<T>(v: &str, f: impl Fn(&str) -> Option<T>) -> Vec<T> {
    v.split(',')
        .map(|s| f(s.trim()).unwrap_or_else(|| panic!("bad value {s:?}\n{USAGE}")))
        .collect()
}

pub fn parse() -> Args {
    let max = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut a = Args {
        seconds: 0.25,
        json: false,
        frames: vec![32, 64, 128],
        shapes: Shape::ALL.to_vec(),
        workers: vec![0, 1, 2, 4, max],
        clock: Clock::Device,
        pools: vec![Pool::Auto],
        headroom: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || {
            it.next()
                .unwrap_or_else(|| panic!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--seconds" => a.seconds = val().parse().expect("--seconds takes a number"),
            "--json" => a.json = true,
            "--headroom" => a.headroom = true,
            "--frames" => a.frames = list(&val(), |s| s.parse().ok()),
            "--graphs" => {
                a.shapes = list(&val(), |s| Shape::ALL.into_iter().find(|g| g.name() == s))
            }
            "--workers" => {
                a.workers = list(&val(), |s| {
                    if s == "max" {
                        Some(max)
                    } else {
                        s.parse().ok()
                    }
                })
            }
            "--clock" => {
                a.clock = match val().as_str() {
                    "device" => Clock::Device,
                    "free" => Clock::Free,
                    other => panic!("unknown clock {other}\n{USAGE}"),
                }
            }
            "--pool" => {
                a.pools = match val().as_str() {
                    "auto" => vec![Pool::Auto],
                    "always" => vec![Pool::Always],
                    "both" => vec![Pool::Always, Pool::Auto],
                    other => panic!("unknown pool {other}\n{USAGE}"),
                }
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => panic!("unknown flag {other}\n{USAGE}"),
        }
    }
    a.workers.sort_unstable();
    a.workers.dedup();
    a
}
