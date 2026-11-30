//! The offline render loop: drive the engine block after block, faster
//! than real time, until the range (and its tail) is in every tap, then
//! line each tap up with the timeline.
//!
//! The engine runs at its live block size (`process` splits each chunk
//! into blocks), so nothing is re-prepared and every plugin keeps its
//! state. A tap's recording starts at the range start but lags it by the
//! latency of the paths into it (PDC); that many leading frames are
//! dropped, so frame 0 of every file is the range start.

use bitdepth_engine::AudioEngine;

use super::job::Job;
use super::taps::Tap;

/// Frames per `process` call.
const CHUNK: usize = 4096;
/// Below this (−90 dBFS) a tail counts as silent.
const QUIET: f32 = 3.2e-5;
/// A tail ends after this long silent, seconds.
const HOLD: f64 = 0.2;

/// What to render, in frames from the range start.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The range's length.
    pub frames: u64,
    /// Longest tail after it, rendered until silence (0 = none).
    pub tail: u64,
}

/// Render `plan` into `taps` (each lagging by `latency[i]`); the engine's
/// transport is already playing from the range start. Returns each tap's
/// stereo recording, aligned and of one common length.
pub fn run(engine: &mut AudioEngine, taps: &[Tap], latency: &[u32], plan: Plan, job: &Job) -> Result<Vec<[Vec<f32>; 2]>, String> {
    let lag = latency.iter().copied().max().unwrap_or(0) as u64;
    let need = plan.frames + lag;
    let cap = need + plan.tail;
    let hold = (HOLD * engine.sample_rate()) as u64;
    let (mut rendered, mut quiet) = (0u64, 0u64);
    while rendered < cap {
        if job.cancelled() {
            return Err("cancelled".into());
        }
        let n = (cap - rendered).min(CHUNK as u64);
        engine.process(&[], &mut [], n as usize);
        let from = rendered;
        rendered += n;
        job.set_progress(rendered.min(need) as f64 / need.max(1) as f64);
        if rendered <= need {
            continue;
        }
        // In the tail: stop once every tap has been silent for `hold`.
        let start = from.max(need);
        let loud = taps.iter().zip(latency).any(|(t, &l)| {
            let rec = t.rec.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let (a, b) = ((start - lag + u64::from(l)) as usize, (rendered - lag + u64::from(l)) as usize);
            rec.iter().any(|side| side.get(a..b.min(side.len())).is_some_and(|s| s.iter().any(|x| x.abs() > QUIET)))
        });
        quiet = if loud { 0 } else { quiet + (rendered - start) };
        if quiet >= hold {
            break;
        }
    }
    // Every tap holds at least `rendered - lag` aligned frames; the file
    // ends where the last tap's tail falls silent.
    let have = (rendered - lag) as usize;
    let mut len = (plan.frames as usize).min(have);
    let mut out = Vec::with_capacity(taps.len());
    for (t, &l) in taps.iter().zip(latency) {
        let mut rec = t.rec.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let sides: [Vec<f32>; 2] = std::array::from_fn(|c| {
            let mut side = std::mem::take(&mut rec[c]);
            side.drain(..(l as usize).min(side.len()));
            side.truncate(have);
            side
        });
        if plan.tail > 0 {
            let last = sides.iter().filter_map(|s| s.iter().rposition(|x| x.abs() > QUIET)).max().map_or(0, |i| i + 1);
            len = len.max(last.min(have));
        }
        out.push(sides);
    }
    for sides in &mut out {
        for s in sides.iter_mut() {
            s.truncate(len);
        }
    }
    Ok(out)
}
