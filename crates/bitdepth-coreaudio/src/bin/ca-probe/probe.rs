//! One probe run: open, play, measure, report.

use crate::args::Args;
use crate::recorder::Recorder;
use crate::stats::{deltas, line, summarize};
use crate::workers;
use bitdepth_coreaudio::{
    default_device, devices, host_time_now, host_time_to_nanos, DirectionLatency, Result, Stream,
    StreamConfig,
};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// -30 dBFS.
const AMPLITUDE: f32 = 0.031_622_8;
const FREQ: f64 = 440.0;
/// Fraction of the period each worker busy-spins per cycle.
const WORKER_LOAD: f64 = 0.10;

pub fn run(a: &Args) -> Result<()> {
    list_devices()?;
    let output = default_device(false)?;
    let input = if a.output_only {
        None
    } else {
        Some(default_device(true)?)
    };
    let config = StreamConfig {
        input,
        output,
        sample_rate: Some(a.rate),
        buffer_frames: a.frames,
    };

    let expected = (a.seconds * a.rate / a.frames as f64 * 1.5) as usize + 256;
    let rec = Arc::new(Recorder::new(expected));
    let cb_rec = rec.clone();
    // Input peak as f32 bits (non-negative floats order like their bits).
    let peak = Arc::new(AtomicU32::new(0));
    let cb_peak = peak.clone();
    let thru = a.thru;
    let step = std::f64::consts::TAU * FREQ / a.rate;
    let mut phase = 0.0f64;
    let stream = Stream::open(config, move |io| {
        let slot = cb_rec.begin(host_time_now());
        let frames = io.frames();
        let (ins, mut outs) = io.split();
        for ch in 0..ins.channels() {
            let p = ins.channel(ch).iter().fold(0.0f32, |m, s| m.max(s.abs()));
            cb_peak.fetch_max(p.to_bits(), Ordering::Relaxed);
        }
        for ch in 0..outs.channels() {
            let mut p = phase;
            for (f, s) in outs.channel(ch).iter_mut().enumerate() {
                *s = (p.sin() as f32) * AMPLITUDE;
                if thru && ins.channels() > 0 {
                    *s += ins.channel(ch % ins.channels())[f];
                }
                p += step;
            }
        }
        phase = (phase + step * frames as f64) % std::f64::consts::TAU;
        cb_rec.end(slot, host_time_now());
    })?;

    println!(
        "\nopened device {} ({}) at {} Hz, {} frames, {} in / {} out{}",
        stream.device().0,
        if stream.is_aggregate() {
            "private aggregate"
        } else {
            "direct"
        },
        stream.sample_rate(),
        stream.buffer_frames(),
        stream.input_channels(),
        stream.output_channels(),
        if thru { ", input monitored" } else { "" },
    );
    print_latency(&stream);

    let workgroup = stream.workgroup();
    match &workgroup {
        Ok(wg) => println!(
            "workgroup: ok, max parallel threads {}",
            wg.max_parallel_threads()
        ),
        Err(e) => println!("workgroup: {e}"),
    }
    let stop = Arc::new(AtomicBool::new(false));
    let period_ns = a.frames as f64 * 1e9 / stream.sample_rate();
    let handles = workers::spawn(
        a.workers,
        Arc::new(stream.worker_setup()),
        rec.clone(),
        stop.clone(),
        (period_ns * WORKER_LOAD) as u64,
    );

    std::thread::sleep(Duration::from_secs_f64(a.seconds));
    stop.store(true, Ordering::Relaxed);
    let reports: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("worker panicked"))
        .collect();
    let (cycles, overloads, oversize) = (
        stream.cycles(),
        stream.overloads(),
        stream.oversize_cycles(),
    );
    drop(stream);

    let us = |t: u64| host_time_to_nanos(t) as f64 / 1e3;
    let c = rec.cycles();
    // Skip the first cycles: start-up ramps the IO thread's cadence.
    let steady = &c[c.len().min(8)..];
    let starts: Vec<f64> = steady.iter().map(|&(s, _)| us(s)).collect();
    let intervals = deltas(&starts);
    let jitter: Vec<f64> = intervals
        .iter()
        .map(|d| (d - period_ns / 1e3).abs())
        .collect();
    let durations: Vec<f64> = steady
        .iter()
        .map(|&(s, e)| us(e.saturating_sub(s)))
        .collect();
    println!("\ncycles {cycles}, overloads {overloads}, oversize {oversize}");
    let peak = f32::from_bits(peak.load(Ordering::Relaxed));
    println!(
        "input peak              {:.1} dBFS",
        20.0 * peak.max(1e-9).log10()
    );
    println!("expected period         {:.1} us", period_ns / 1e3);
    println!("{}", line("callback interval", summarize(&intervals)));
    println!("{}", line("interval jitter |d-T|", summarize(&jitter)));
    println!("{}", line("callback duration", summarize(&durations)));
    for r in &reports {
        let s = r.status.as_ref();
        println!(
            "worker {}: policy {}, join {}, served {} cycles",
            s.map_or(0, |s| s.index),
            s.map_or("not run".into(), |s| outcome(&s.policy)),
            s.map_or("not run".into(), |s| outcome(&s.join)),
            r.served,
        );
        println!("{}", line("  wake after cycle", summarize(&r.wake_us)));
    }
    Ok(())
}

fn outcome(r: &Result<()>) -> String {
    match r {
        Ok(()) => "ok".into(),
        Err(e) => format!("FAILED ({e})"),
    }
}

fn list_devices() -> Result<()> {
    println!(
        "{:>4}  {:<36} {:>3} {:>3} {:>7}  {:<11} default",
        "id", "name", "in", "out", "rate", "buffer"
    );
    for d in devices()? {
        let def = match (d.is_default_input, d.is_default_output) {
            (true, true) => "in+out",
            (true, false) => "in",
            (false, true) => "out",
            _ => "",
        };
        println!(
            "{:>4}  {:<36} {:>3} {:>3} {:>7}  {:<11} {def}",
            d.id.0,
            d.name.chars().take(36).collect::<String>(),
            d.input_channels,
            d.output_channels,
            d.nominal_sample_rate,
            format!("{}..{}", d.buffer_frames.min, d.buffer_frames.max),
        );
    }
    Ok(())
}

fn print_latency(stream: &Stream) {
    let l = stream.latency();
    let show = |name: &str, d: &DirectionLatency| {
        println!(
            "{name} latency: {} frames = {:.2} ms (device {} + safety {} + buffer {} + stream {})",
            d.total_frames(),
            d.millis(l.sample_rate),
            d.device,
            d.safety_offset,
            d.buffer,
            d.stream
        );
    };
    if let Some(i) = &l.input {
        show("input ", i);
    }
    show("output", &l.output);
    if let Some(rt) = l.round_trip_frames() {
        println!(
            "round trip: {rt} frames = {:.2} ms",
            rt as f64 * 1000.0 / l.sample_rate
        );
    }
}
