//! Table and JSON output.

use crate::run::{Row, SAMPLE_RATE};

pub fn header() {
    println!(
        "{:<10} {:>6} {:<8} {:>2} {:>8} {:>8} {:>8} {:>8} {:>5} {:>7} {:>8} {:>10} {:>10} {:>7} {:>6}  nodes/clusters/buffers/delays",
        "graph",
        "frames",
        "mode",
        "wk",
        "mean_us",
        "p99_us",
        "p99.9_us",
        "max_us",
        "xruns",
        "blocks",
        "cpu_us",
        "instr/blk",
        "cycles/blk",
        "preempt",
        "alone%"
    );
}

/// What a row reports, per block where that means something.
struct Numbers {
    period_us: f64,
    cpu_us: f64,
    instructions: Option<f64>,
    cycles: Option<f64>,
    /// Times a thread was taken off its core during the run.
    preempted: Option<u64>,
}

fn numbers(r: &Row) -> Numbers {
    let per = |n: u64| n as f64 / r.blocks as f64;
    Numbers {
        period_us: r.frames as f64 / SAMPLE_RATE * 1e6,
        cpu_us: r.cost.cpu.as_secs_f64() * 1e6 / r.blocks as f64,
        instructions: r.cost.work.map(|w| per(w.0)),
        cycles: r.cost.work.map(|w| per(w.1)),
        preempted: r.cost.preempted,
    }
}

fn or_dash<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

pub fn line(r: &Row) {
    let (s, n) = (&r.stats, numbers(r));
    let us = |util: f64| util * n.period_us;
    println!(
        "{:<10} {:>6} {:<8} {:>2} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>5} {:>7} {:>8.1} {:>10} {:>10} {:>7} {:>6.1}  {}/{}/{}/{}",
        r.graph,
        r.frames,
        r.mode,
        r.workers,
        us(s.mean),
        us(s.p99),
        us(s.p999),
        us(s.max),
        s.xruns,
        s.blocks,
        n.cpu_us,
        or_dash(n.instructions.map(|v| v.round())),
        or_dash(n.cycles.map(|v| v.round())),
        or_dash(n.preempted),
        r.alone as f64 * 100.0 / r.blocks as f64,
        r.compiled.nodes,
        r.compiled.clusters,
        r.compiled.buffers,
        r.compiled.delays,
    );
}

pub fn json(rows: &[Row]) {
    let items: Vec<String> = rows
        .iter()
        .map(|r| {
            let (s, n) = (&r.stats, numbers(r));
            let num = |v: Option<f64>| v.map_or_else(|| "null".into(), |v| format!("{v:.1}"));
            format!(
                "{{\"graph\":\"{}\",\"frames\":{},\"mode\":\"{}\",\"workers\":{},\"period_us\":{:.1},\"mean\":{:.5},\"p99\":{:.5},\"p999\":{:.5},\"max\":{:.5},\"xruns\":{},\"blocks\":{},\"cpu_us_per_block\":{:.1},\"instructions_per_block\":{},\"cycles_per_block\":{},\"preempted\":{},\"alone\":{:.4},\"nodes\":{},\"clusters\":{},\"buffers\":{},\"delays\":{}}}",
                r.graph, r.frames, r.mode, r.workers, n.period_us, s.mean, s.p99, s.p999, s.max, s.xruns, s.blocks, n.cpu_us,
                num(n.instructions), num(n.cycles), or_dash(n.preempted).replace('-', "null"),
                r.alone as f64 / r.blocks as f64, r.compiled.nodes, r.compiled.clusters, r.compiled.buffers, r.compiled.delays
            )
        })
        .collect();
    println!("[\n  {}\n]", items.join(",\n  "));
}
