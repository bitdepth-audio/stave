//! Table and JSON output.

use crate::run::{Row, SAMPLE_RATE};

pub fn header() {
    println!(
        "{:<8} {:>6} {:<10} {:>3} {:>7} {:>7} {:>7} {:>7} {:>6} {:>8} {:>9}",
        "graph",
        "frames",
        "mode",
        "wk",
        "mean",
        "p99",
        "p99.9",
        "max",
        "xruns",
        "blocks",
        "cpu/blk"
    );
}

pub fn line(r: &Row) {
    let s = &r.stats;
    let period_us = r.frames as f64 / SAMPLE_RATE * 1e6;
    println!(
        "{:<8} {:>6} {:<10} {:>3} {:>7.3} {:>7.3} {:>7.3} {:>7.3} {:>6} {:>8} {:>7.0}us  ({:.0}us period)",
        r.graph, r.frames, r.mode, r.workers, s.mean, s.p99, s.p999, s.max, s.xruns, s.blocks, r.cpu_us, period_us
    );
}

pub fn json(rows: &[Row]) {
    let items: Vec<String> = rows
        .iter()
        .map(|r| {
            let s = &r.stats;
            format!(
                "{{\"graph\":\"{}\",\"frames\":{},\"mode\":\"{}\",\"workers\":{},\"mean\":{:.5},\"p99\":{:.5},\"p999\":{:.5},\"max\":{:.5},\"xruns\":{},\"blocks\":{},\"cpu_us_per_block\":{:.1}}}",
                r.graph, r.frames, r.mode, r.workers, s.mean, s.p99, s.p999, s.max, s.xruns, s.blocks, r.cpu_us
            )
        })
        .collect();
    println!("[\n  {}\n]", items.join(",\n  "));
}
