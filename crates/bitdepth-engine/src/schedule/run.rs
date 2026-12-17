//! Running one cluster: mix, delay and node steps, with idle-skip.

use std::panic::{catch_unwind, AssertUnwindSafe};

use super::{BlockInfo, BufList, Schedule, Scratch, Step};
use crate::engine::FaultCell;
use crate::{simd, Fault, ProcessContext, TaskPool};
use stave_simd::Body;

/// Run every step of cluster `c` for the current block, unless a fault
/// stands. Processors get `pool` to fan work out to. A panic in the
/// cluster stops it there and raises `fault`, blamed on the node whose
/// processor was running.
///
/// # Safety
/// The caller has the exclusive right to run `c` this block: every
/// predecessor cluster has finished and its writes are visible (Acquire),
/// no other thread runs `c`, and worker 0 wrote `s.block` before
/// publishing the block.
pub(crate) unsafe fn run_cluster(
    s: &Schedule,
    c: usize,
    scratch: &mut Scratch,
    pool: &dyn TaskPool,
    fault: &FaultCell,
) {
    if fault.raised() {
        return;
    }
    let ran = catch_unwind(AssertUnwindSafe(|| {
        s.level.run(Steps {
            s,
            c,
            scratch,
            pool,
        })
    }));
    if ran.is_err() {
        // SAFETY: caller contract: the cluster's slots are this thread's.
        fault.raise(unsafe { blame(s, c) });
    }
}

/// The steps below are always inlined on x86_64 so that all of them
/// land in [`Steps`]'s level body (`bare64` 104 -> 55 µs a block on an
/// i9-9900); elsewhere the level is the baseline and they keep the
/// compiler's own choice (forced inline cost the M1 1.2% on `stopped64`).
///
/// A cluster's steps for one block, as the schedule's [`Level`](stave_simd::Level) runs
/// them: the mixes and silence scans (`simd::add`, `simd::peak`) run
/// 256 bits wide where the processor has AVX2. Made only in
/// `run_cluster`, under its contract.
struct Steps<'a> {
    s: &'a Schedule,
    c: usize,
    scratch: &'a mut Scratch,
    pool: &'a dyn TaskPool,
}

impl Body for Steps<'_> {
    type Output = ();
    #[inline(always)]
    fn run(self) {
        // SAFETY: `Steps` is made only in `run_cluster`, whose caller has
        // the exclusive right to run cluster `c` this block.
        unsafe { run_steps(self.s, self.c, self.scratch, self.pool) }
    }
}

/// The node of cluster `c` whose processor did not return from `process`.
///
/// # Safety
/// As `run_cluster`.
unsafe fn blame(s: &Schedule, c: usize) -> Fault {
    let (a, b) = s.clusters[c].steps;
    s.steps[a as usize..b as usize]
        .iter()
        .find_map(|step| match *step {
            // SAFETY: caller contract.
            Step::Node { slot, .. } if unsafe { (*s.slots[slot as usize].ptr()).faulted } => {
                s.node_of(slot)
            }
            _ => None,
        })
        .map_or(Fault::Engine, Fault::Node)
}

/// # Safety
/// As `run_cluster`.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn run_steps(s: &Schedule, c: usize, scratch: &mut Scratch, pool: &dyn TaskPool) {
    // SAFETY: written by worker 0 before the block was published.
    let info = unsafe { *s.block.ptr() };
    let (a, b) = s.clusters[c].steps;
    // A mix is the input of the node step after it: a sum that was not
    // finite is counted on that node's meter.
    let mut overflowed = false;
    for step in &s.steps[a as usize..b as usize] {
        // SAFETY: steps of `c` touch only buffers and slots the compiler
        // assigned to `c` or to its finished predecessors (caller contract).
        unsafe {
            match *step {
                Step::Mix { dst, srcs } => overflowed |= !mix(s, dst, srcs, info.frames),
                Step::Delay { slot, src, dst } => delay(s, slot, src, dst, info.frames, scratch),
                Step::Node { slot, ins, outs } => {
                    if std::mem::take(&mut overflowed) {
                        (*s.slots[slot as usize].ptr()).meter.record_non_finite();
                    }
                    node(s, slot, ins, outs, info, scratch, pool);
                }
            }
        }
    }
}

/// # Safety
/// As `run_cluster`.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn all_silent(s: &Schedule, bufs: &[u32]) -> bool {
    // SAFETY: caller contract — these buffers are finished inputs.
    bufs.iter().all(|&b| unsafe { s.arena.is_silent(b) })
}

/// # Safety
/// As `run_cluster`; `bufs` are owned by the running cluster.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn zero(s: &Schedule, bufs: &[u32], frames: usize) {
    for &b in bufs {
        // SAFETY: caller contract.
        unsafe { s.arena.clear(b, frames) };
    }
}

/// Mark each buffer's silence from its peak; returns the largest peak.
/// If that is not finite (a buffer holds a NaN or an infinity) every
/// buffer is zeroed, so the sample never leaves the node or delay that
/// made it (`mix` does the same for a sum), and the non-finite peak is
/// still returned for the caller to count.
///
/// # Safety
/// As `zero`.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn settle(s: &Schedule, bufs: &[u32], frames: usize) -> f32 {
    let mut peak = 0.0f32;
    for &b in bufs {
        // SAFETY: caller contract.
        unsafe {
            let p = simd::peak(s.arena.read(b, frames));
            s.arena.set_silent(b, p == 0.0);
            // Keeps a NaN, which `f32::max` would drop.
            if p > peak || p.is_nan() {
                peak = p;
            }
        }
    }
    if !peak.is_finite() {
        // SAFETY: caller contract.
        unsafe { zero(s, bufs, frames) };
    }
    peak
}

/// Sum the sources into `dst`. False if a sum was not finite (two finite
/// sources can add up to an infinity): every `dst` buffer is then zeroed,
/// so the sum never reaches the node it was for. Only a channel that
/// more than one source was added into is scanned; a lone source was
/// settled by whatever made it.
///
/// # Safety
/// As `run_cluster`.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn mix(s: &Schedule, dst: BufList, srcs: BufList, frames: usize) -> bool {
    let sources = &s.mix_srcs[srcs.start as usize..(srcs.start + srcs.len) as usize];
    let dst = s.list(dst);
    let mut finite = true;
    for (c, &db) in dst.iter().enumerate() {
        // SAFETY: dst buffers belong to this cluster; sources are finished.
        unsafe {
            let mut d: Option<&mut [f32]> = None;
            let mut summed = false;
            for &l in sources {
                let src = s.list(l);
                let sb = src[c % src.len()];
                if s.arena.is_silent(sb) {
                    continue;
                }
                match d.as_deref_mut() {
                    None => {
                        d = Some({
                            let w = s.arena.write(db, frames);
                            w.copy_from_slice(s.arena.read(sb, frames));
                            w
                        })
                    }
                    Some(w) => {
                        simd::add(w, s.arena.read(sb, frames));
                        summed = true;
                    }
                }
            }
            match d {
                Some(w) => {
                    finite &= !summed || simd::peak(w).is_finite();
                    s.arena.set_silent(db, false);
                }
                None => s.arena.clear(db, frames),
            }
        }
    }
    if !finite {
        // SAFETY: caller contract.
        unsafe { zero(s, dst, frames) };
    }
    finite
}

/// # Safety
/// As `run_cluster`; `slot` is a delay of this cluster.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn delay(
    s: &Schedule,
    slot: u32,
    src: BufList,
    dst: BufList,
    frames: usize,
    scratch: &mut Scratch,
) {
    // SAFETY: the delay slot belongs to this cluster.
    let ds = unsafe { &mut *s.delays[slot as usize].ptr() };
    let (src, dst) = (s.list(src), s.list(dst));
    // SAFETY: caller contract.
    let in_silent = unsafe { all_silent(s, src) };
    let drained = in_silent && ds.quiet >= ds.amount;
    ds.quiet = if in_silent {
        ds.quiet.saturating_add(frames as u32)
    } else {
        0
    };
    let Some(line) = ds.delay.as_mut().filter(|_| !drained) else {
        // SAFETY: caller contract.
        unsafe { zero(s, dst, frames) };
        return;
    };
    {
        // SAFETY: src and dst are distinct (compiler) and owned as stated.
        let mut bound = unsafe { scratch.bind(&s.arena, src, dst, frames) };
        let (ins, outs) = bound.io();
        line.run(ins, outs, frames);
    }
    // SAFETY: caller contract.
    unsafe { settle(s, dst, frames) };
}

/// Output below this peak (-120 dBFS) counts as silence for sleeping.
const INAUDIBLE: f32 = 1e-6;
/// Frames of quiet input and inaudible output before a node that may sleep
/// does (about three seconds at 44.1 kHz).
const SLEEP_AFTER: u32 = 1 << 17;
/// Frames of silent input, with the transport stopped, after which an
/// effect sleeps even though it is still audible (about 11 seconds at
/// 48 kHz: past any musical tail). Without this an effect that makes sound
/// from silence (tape noise, self-oscillating feedback) and everything
/// after it ran forever while stopped: on the DIVISI session the 2BUS FX
/// return's noise kept Smear and Worldline busy and the window's meters
/// live, ~80% CPU with nothing playing. Live input is never silent, and
/// play wakes every node.
const STOPPED_SLEEP_AFTER: u32 = 1 << 19;

/// # Safety
/// As `run_cluster`; `slot` is a node of this cluster.
#[cfg_attr(target_arch = "x86_64", inline(always))]
unsafe fn node(
    s: &Schedule,
    slot: u32,
    ins: BufList,
    outs: BufList,
    info: BlockInfo,
    scratch: &mut Scratch,
    pool: &dyn TaskPool,
) {
    let frames = info.frames;
    // SAFETY: the node slot belongs to this cluster.
    let ns = unsafe { &mut *s.slots[slot as usize].ptr() };
    let (ins, outs) = (s.list(ins), s.list(outs));
    // Events past this block (a block cut at a loop wrap) wait for the next.
    let due = ns.events.partition_point(|e| (e.frame as usize) < frames);
    // SAFETY: caller contract.
    let quiet = unsafe { all_silent(s, ins) } && due == 0;
    // The transport starting, stopping or moving wakes a sleeping node.
    let t = info.transport;
    let moved = (t.playing, t.position) != ns.seen;
    ns.seen = (
        t.playing,
        t.position + if t.playing { frames as u64 } else { 0 },
    );
    if moved || !quiet {
        ns.hushed = 0;
    }
    let idle = match &ns.processor {
        None => true,
        Some(_) if ns.parked => true,
        Some(p) => {
            quiet
                && (p.tail().is_some_and(|t| u64::from(ns.quiet) >= u64::from(t) + u64::from(ns.latency))
            || (ns.hushed >= SLEEP_AFTER && p.may_sleep(&t))
            // Effects only: a source (no inputs) may run stopped on purpose.
            || (!t.playing && !ins.is_empty() && ns.quiet >= STOPPED_SLEEP_AFTER))
        }
    };
    ns.quiet = if quiet {
        ns.quiet.saturating_add(frames as u32)
    } else {
        0
    };
    let processor = match ns.processor.as_mut() {
        Some(p) if !idle => p,
        _ => {
            // SAFETY: caller contract.
            unsafe { zero(s, outs, frames) };
            ns.take_events(due, frames);
            return;
        }
    };
    // Up for the length of the call: a panic leaves it up (see `blame`).
    ns.faulted = true;
    if ns.degraded != info.degrade as u8 {
        ns.degraded = info.degrade as u8;
        processor.degrade(info.degrade);
    }
    {
        // SAFETY: ins/outs are distinct buffers (outputs are acquired while
        // inputs are still held) and owned as the caller contract states.
        let mut bound = unsafe { scratch.bind(&s.arena, ins, outs, frames) };
        let (inputs, outputs) = bound.io();
        let mut cx = ProcessContext {
            inputs,
            outputs,
            frames,
            events: &ns.events[..due],
            transport: info.transport,
            pool,
        };
        processor.process(&mut cx);
    }
    ns.faulted = false;
    // SAFETY: caller contract.
    let peak = unsafe { settle(s, outs, frames) };
    if peak.is_finite() {
        ns.meter.record(peak);
    } else {
        ns.meter.record_non_finite();
    }
    // A non-finite peak is not below the floor: the node is heard as
    // silence but is not hushed, so it runs on and can recover.
    ns.hushed = if quiet && peak < INAUDIBLE {
        ns.hushed.saturating_add(frames as u32)
    } else {
        0
    };
    ns.take_events(due, frames);
}
