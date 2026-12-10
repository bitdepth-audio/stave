//! bitdepth-bench: what the engine costs over a graph matrix (wide, deep,
//! skewed, bus-heavy, a Bloom-shaped session) × block sizes × executor
//! modes, with no audio device: block times against the deadline, and
//! the CPU time, instructions and cycles each block took. Or, with
//! `--headroom`, how much a session can hold before a block is late
//! ([`headroom`]). Run in release mode.

mod args;
mod counters;
mod fan;
mod graphs;
mod headroom;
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
    if a.headroom {
        return search(&a, &modes);
    }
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

/// The headroom of every mode: tracks per buffer size, then the smallest
/// buffer per graph. One line each as it is found, or JSON at the end.
fn search(a: &args::Args, modes: &[ExecMode]) {
    let mut found = Vec::new();
    for &frames in &a.frames {
        for &exec in modes {
            let n = headroom::tracks(frames, exec, a.seconds);
            let (mode, workers) = run::mode(exec);
            if !a.json {
                println!("tracks  {frames:>5} frames  {mode:<8} {workers:>2}  {n}");
            }
            found.push(format!(
                "{{\"kind\":\"tracks\",\"frames\":{frames},\"mode\":\"{mode}\",\"workers\":{workers},\"tracks\":{n}}}"
            ));
        }
    }
    for &shape in &a.shapes {
        for &exec in modes {
            let frames = headroom::buffer(shape, &a.frames, exec, a.seconds);
            let (mode, workers) = run::mode(exec);
            let shown = frames.map_or_else(|| "null".to_string(), |f| f.to_string());
            if !a.json {
                println!(
                    "buffer  {:<10} {mode:<8} {workers:>2}  {shown}",
                    shape.name()
                );
            }
            found.push(format!(
                "{{\"kind\":\"buffer\",\"graph\":\"{}\",\"mode\":\"{mode}\",\"workers\":{workers},\"frames\":{shown}}}",
                shape.name()
            ));
        }
    }
    if a.json {
        println!("[\n  {}\n]", found.join(",\n  "));
    }
}
