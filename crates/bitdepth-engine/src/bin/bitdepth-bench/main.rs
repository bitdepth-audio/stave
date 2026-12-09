//! bitdepth-bench: what the engine costs over a graph matrix (wide, deep,
//! skewed, bus-heavy, a Bloom-shaped session) × block sizes × executor
//! modes, with no audio device: block times against the deadline, and
//! the CPU time, instructions and cycles each block took. Run in release
//! mode.

mod args;
mod counters;
mod fan;
mod graphs;
mod priority;
mod report;
mod run;
mod session;
mod spin;

use bitdepth_engine::ExecMode;

fn main() {
    let a = args::parse();
    let modes: Vec<ExecMode> = a
        .workers
        .iter()
        .flat_map(|&workers| match workers {
            0 => vec![ExecMode::Serial],
            workers => a
                .pools
                .iter()
                .map(|pool| match pool {
                    args::Pool::Always => ExecMode::Parallel { workers },
                    args::Pool::Auto => ExecMode::Auto { workers },
                })
                .collect(),
        })
        .collect();
    if !a.json {
        report::header();
    }
    let mut rows = Vec::new();
    for &shape in &a.shapes {
        for &frames in &a.frames {
            for &mode in &modes {
                let row = run::run(shape, frames, mode, a.seconds, a.clock);
                if !a.json {
                    report::line(&row);
                }
                rows.push(row);
            }
        }
    }
    if a.json {
        report::json(&rows);
    }
}
