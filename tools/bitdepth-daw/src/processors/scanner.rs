//! Detect connections: measure every input's noise floor (a powered synth
//! or preamp sits well above an empty input), then play a short, quiet
//! tone out of each candidate output pair in turn and listen on every
//! input — an input that hears it is patched to that output through
//! outboard gear, and the tone's arrival time is the round trip.
//!
//! Results go to the window through atomics; nothing here allocates
//! after construction.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

use bitdepth_engine::{ProcessContext, Processor};

const SETTLE_S: f64 = 0.3;
const FLOOR_S: f64 = 1.0;
const TONE_S: f64 = 0.5;
const GAP_S: f64 = 0.4;
/// −24 dBFS: audible but gentle on anything listening to those outputs.
const LEVEL: f32 = 0.063;
const FREQ: f32 = 997.0;

/// What a scan found, filled as it runs.
pub struct ScanReport {
    pub inputs: usize,
    /// The output pairs tested, in order.
    pub pairs: Vec<[usize; 2]>,
    /// Per input: mean level with nothing playing, dB (f32 bits).
    pub floor: Vec<AtomicU32>,
    /// Per (pair × input): mean level while that pair played, dB.
    pub heard: Vec<AtomicU32>,
    /// Per (pair × input): frames from the tone's start to its arrival
    /// (`u32::MAX` if it never arrived).
    pub delay: Vec<AtomicU32>,
    /// Pairs finished so far, and whether the scan is over.
    pub progress: AtomicU32,
    pub done: AtomicBool,
}

impl ScanReport {
    pub fn new(inputs: usize, pairs: Vec<[usize; 2]>) -> Arc<ScanReport> {
        let cells = || {
            (0..inputs * pairs.len())
                .map(|_| AtomicU32::new(0))
                .collect::<Vec<_>>()
        };
        Arc::new(ScanReport {
            inputs,
            floor: (0..inputs).map(|_| AtomicU32::new(0)).collect(),
            heard: cells(),
            delay: (0..inputs * pairs.len())
                .map(|_| AtomicU32::new(u32::MAX))
                .collect(),
            pairs,
            progress: AtomicU32::new(0),
            done: AtomicBool::new(false),
        })
    }

    pub fn floor_db(&self, input: usize) -> f32 {
        f32::from_bits(self.floor[input].load(Relaxed))
    }
    pub fn heard_db(&self, pair: usize, input: usize) -> f32 {
        f32::from_bits(self.heard[pair * self.inputs + input].load(Relaxed))
    }
    pub fn delay(&self, pair: usize, input: usize) -> Option<u32> {
        Some(self.delay[pair * self.inputs + input].load(Relaxed)).filter(|d| *d != u32::MAX)
    }
}

fn db(mean_square: f64) -> f32 {
    (10.0 * mean_square.max(1e-15).log10()) as f32
}

pub struct Scanner {
    report: Arc<ScanReport>,
    rate: f64,
    /// Frames since the scan began.
    t: u64,
    /// Running sums of squares per input for the current window.
    sums: Vec<f64>,
    /// Floor RMS per input (for arrival detection).
    floor_rms: Vec<f32>,
}

impl Scanner {
    pub fn new(report: Arc<ScanReport>) -> Self {
        let n = report.inputs;
        Scanner {
            report,
            rate: 48_000.0,
            t: 0,
            sums: vec![0.0; n],
            floor_rms: vec![0.0; n],
        }
    }

    fn frames(&self, s: f64) -> u64 {
        (s * self.rate) as u64
    }
}

impl Processor for Scanner {
    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.rate = sample_rate;
    }

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        for out in cx.outputs.iter_mut() {
            out[..n].fill(0.0);
        }
        let r = self.report.clone();
        if r.done.load(Relaxed) {
            return;
        }
        let (settle, floor_end) = (self.frames(SETTLE_S), self.frames(SETTLE_S + FLOOR_S));
        let (tone, step) = (self.frames(TONE_S), self.frames(TONE_S + GAP_S));
        let ins = cx.inputs.len().min(r.inputs);
        for i in 0..n {
            let t = self.t + i as u64;
            if t >= settle && t < floor_end {
                for (c, sum) in self.sums.iter_mut().enumerate().take(ins) {
                    *sum += f64::from(cx.inputs[c][i]).powi(2);
                }
                if t + 1 == floor_end {
                    let len = (floor_end - settle) as f64;
                    for c in 0..ins {
                        let ms = self.sums[c] / len;
                        r.floor[c].store(db(ms).to_bits(), Relaxed);
                        self.floor_rms[c] = ms.sqrt() as f32;
                        self.sums[c] = 0.0;
                    }
                }
                continue;
            }
            if t < floor_end {
                continue;
            }
            let k = ((t - floor_end) / step) as usize;
            if k >= r.pairs.len() {
                r.done.store(true, Relaxed);
                break;
            }
            let at = (t - floor_end) % step;
            if at < tone {
                let x = (std::f32::consts::TAU * FREQ * at as f32 / self.rate as f32).sin() * LEVEL;
                for &ch in &r.pairs[k] {
                    if let Some(out) = cx.outputs.get_mut(ch) {
                        out[i] = x;
                    }
                }
            }
            // Listen through the tone and the gap (gear delays and rings on).
            for c in 0..ins {
                let x = cx.inputs[c][i];
                self.sums[c] += f64::from(x).powi(2);
                let cell = k * r.inputs + c;
                if r.delay[cell].load(Relaxed) == u32::MAX
                    && x.abs() > (self.floor_rms[c] * 8.0).max(0.002)
                {
                    r.delay[cell].store(at as u32, Relaxed);
                }
            }
            if at + 1 == step {
                for c in 0..ins {
                    r.heard[k * r.inputs + c]
                        .store(db(self.sums[c] / step as f64).to_bits(), Relaxed);
                    self.sums[c] = 0.0;
                }
                r.progress.store(k as u32 + 1, Relaxed);
            }
        }
        self.t += n as u64;
    }
}
