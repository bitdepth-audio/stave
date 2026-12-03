//! Worker threads that join the IO workgroup through the stream's hook
//! and do a little busy work every cycle.

use crate::recorder::Recorder;
use bitdepth_coreaudio::{current_worker_status, host_time_now, host_time_to_nanos, WorkerStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

pub struct WorkerReport {
    pub status: Option<WorkerStatus>,
    pub served: u64,
    /// Cycle start -> worker noticed it, in microseconds.
    pub wake_us: Vec<f64>,
}

pub fn spawn(
    n: usize,
    hook: Arc<dyn Fn(usize) + Send + Sync>,
    rec: Arc<Recorder>,
    stop: Arc<AtomicBool>,
    busy_ns: u64,
) -> Vec<JoinHandle<WorkerReport>> {
    (0..n)
        .map(|i| {
            let (hook, rec, stop) = (hook.clone(), rec.clone(), stop.clone());
            std::thread::Builder::new()
                .name(format!("ca-probe-worker-{i}"))
                .spawn(move || run(i, &*hook, &rec, &stop, busy_ns))
                .expect("spawn worker")
        })
        .collect()
}

fn run(
    i: usize,
    hook: &dyn Fn(usize),
    rec: &Recorder,
    stop: &AtomicBool,
    busy_ns: u64,
) -> WorkerReport {
    hook(i);
    let status = current_worker_status();
    let mut wake_us = Vec::with_capacity(1 << 16);
    let mut served = 0;
    let mut seen = rec.block.load(Ordering::Acquire);
    let mut spins = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let b = rec.block.load(Ordering::Acquire);
        if b == seen {
            spins += 1;
            if spins < 2000 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
            continue;
        }
        spins = 0;
        seen = b;
        let start = rec.block_start.load(Ordering::Relaxed);
        let woke = host_time_now();
        wake_us.push(host_time_to_nanos(woke.saturating_sub(start)) as f64 / 1e3);
        while host_time_to_nanos(host_time_now() - woke) < busy_ns {
            std::hint::spin_loop();
        }
        served += 1;
    }
    WorkerReport {
        status,
        served,
        wake_us,
    }
}
