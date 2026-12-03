//! A synthetic node that fans its cost out through the engine's task
//! pool, as a CLAP plug-in using `thread-pool` would.

use std::hint::spin_loop;
use std::time::{Duration, Instant};

use bitdepth_engine::{ProcessContext, Processor};

/// Runs `tasks` pool tasks per block, each busy-spinning for `cost`,
/// then writes a small DC offset so it is never silent or idle-skipped.
pub struct FanNode {
    tasks: u32,
    cost: Duration,
}

impl FanNode {
    pub fn new(tasks: u32, micros: u64) -> Self {
        Self {
            tasks,
            cost: Duration::from_micros(micros),
        }
    }
}

impl Processor for FanNode {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let cost = self.cost;
        cx.pool.run(self.tasks, &|_| {
            let start = Instant::now();
            while start.elapsed() < cost {
                spin_loop();
            }
        });
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(1e-3);
        }
    }
}
