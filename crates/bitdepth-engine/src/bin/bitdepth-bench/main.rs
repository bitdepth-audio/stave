//! bitdepth-bench: deadline utilisation of the engine over a graph matrix
//! (wide, deep, skewed, bus-heavy) × block sizes × executor modes, driven
//! by a fake device clock. Run in release mode.

mod args;
mod fan;
mod graphs;
mod report;
mod run;
mod spin;

use bitdepth_engine::{ExecMode, WaitStrategy};

fn main() {
    let a = args::parse();
    let mut modes = vec![ExecMode::Serial];
    for wait in [
        WaitStrategy::Spin,
        WaitStrategy::SpinYield,
        WaitStrategy::HYBRID,
        WaitStrategy::Park,
    ] {
        for &workers in &a.workers {
            modes.push(ExecMode::Parallel { workers, wait });
        }
    }
    if !a.json {
        report::header();
    }
    let mut rows = Vec::new();
    for &shape in &a.shapes {
        for &frames in &a.frames {
            for &mode in &modes {
                let row = run::run(shape, frames, mode, a.seconds);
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
