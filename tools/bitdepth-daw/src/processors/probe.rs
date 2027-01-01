//! Play a test signal out of chosen device outputs and record chosen
//! inputs on the same sample clock: the engine half of hardware capture
//! (impulse responses, device models). Playback and recording start in
//! the same block, so the hardware's round trip is fixed and found later
//! by analysis (the capture signal carries its own alignment marks).
//!
//! Everything is allocated up front; the finished recording goes back to
//! the main thread through a ring, so the audio thread never frees it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use bitdepth_engine::ring::{ring, Consumer, Producer};
use bitdepth_engine::{ProcessContext, Processor};

/// How far the recording runs past the signal's end (room for the round
/// trip and the hardware's decay), seconds.
pub const TAIL_S: f64 = 1.0;

/// How a probe is going, for the window.
#[derive(Default)]
pub struct ProbeStatus {
    /// Frames recorded so far, and how many in all.
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// The recording's peak so far (linear, f32 bits): clipping shows here.
    pub peak: AtomicU64,
    pub finished: AtomicBool,
}

impl ProbeStatus {
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Relaxed) as u32)
    }
}

/// The main thread's end: the recording, once it is done.
pub struct ProbeResult {
    rx: Consumer<Vec<Vec<f32>>>,
    pub status: Arc<ProbeStatus>,
}

impl ProbeResult {
    /// The recording (one buffer per input recorded), when it is finished.
    pub fn take(&mut self) -> Option<Vec<Vec<f32>>> {
        self.rx.pop()
    }
}

pub struct Probe {
    signal: Arc<[f32]>,
    outs: Vec<usize>,
    ins: Vec<usize>,
    rec: Vec<Vec<f32>>,
    at: usize,
    tx: Producer<Vec<Vec<f32>>>,
    status: Arc<ProbeStatus>,
    sent: bool,
}

impl Probe {
    /// Play `signal` (already at its send level) on device outputs `outs`
    /// and record inputs `ins` until `tail` frames past its end.
    pub fn new(
        signal: Arc<[f32]>,
        outs: Vec<usize>,
        ins: Vec<usize>,
        tail: usize,
    ) -> (Probe, ProbeResult) {
        let total = signal.len() + tail;
        let rec = ins.iter().map(|_| vec![0.0; total]).collect();
        let status = Arc::new(ProbeStatus::default());
        status.total.store(total as u64, Relaxed);
        let (tx, rx) = ring(1);
        let probe = Probe {
            signal,
            outs,
            ins,
            rec,
            at: 0,
            tx,
            status: status.clone(),
            sent: false,
        };
        (probe, ProbeResult { rx, status })
    }
}

impl Processor for Probe {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        for out in cx.outputs.iter_mut() {
            out[..n].fill(0.0);
        }
        let total = self.rec.first().map_or(0, Vec::len);
        if self.at >= total {
            if !self.sent {
                // The ring holds exactly this one recording, so it has room.
                let _ = self.tx.push(std::mem::take(&mut self.rec));
                self.sent = true;
                self.status.finished.store(true, Relaxed);
            }
            return;
        }
        let k = n.min(total - self.at);
        // Out: the signal on every chosen output (silence past its end).
        for &o in &self.outs {
            if let Some(out) = cx.outputs.get_mut(o) {
                for (i, y) in out[..k].iter_mut().enumerate() {
                    *y = self.signal.get(self.at + i).copied().unwrap_or(0.0);
                }
            }
        }
        // In: every chosen input, from the same frame.
        let mut peak = self.status.peak();
        for (r, &c) in self.rec.iter_mut().zip(&self.ins) {
            if let Some(input) = cx.inputs.get(c) {
                r[self.at..self.at + k].copy_from_slice(&input[..k]);
                peak = input[..k].iter().fold(peak, |m, x| m.max(x.abs()));
            }
        }
        self.status.peak.store(u64::from(peak.to_bits()), Relaxed);
        self.at += k;
        self.status.done.store(self.at as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_engine::{InlinePool, Transport};

    /// A loopback with a fixed delay: what goes out of output 1 comes back
    /// on input 0 `delay` blocks later.
    #[test]
    fn records_the_return_sample_locked() {
        let signal: Arc<[f32]> = (0..1000)
            .map(|i| (i as f32 * 0.01).sin() * 0.5)
            .collect::<Vec<_>>()
            .into();
        let (mut p, mut res) = Probe::new(signal.clone(), vec![1], vec![0], 300);
        let pool = InlinePool;
        let block = 64;
        let mut history: Vec<f32> = Vec::new();
        let delay = 2 * block;
        for b in 0..30 {
            let mut input = vec![0.0f32; block];
            for (i, x) in input.iter_mut().enumerate() {
                let t = b * block + i;
                *x = if t >= delay {
                    history.get(t - delay).copied().unwrap_or(0.0)
                } else {
                    0.0
                };
            }
            let mut outs = vec![vec![0.0f32; block]; 2];
            {
                let ins: Vec<&[f32]> = vec![&input];
                let mut o: Vec<&mut [f32]> = outs.iter_mut().map(|v| v.as_mut_slice()).collect();
                let mut cx = ProcessContext {
                    inputs: &ins,
                    outputs: &mut o,
                    frames: block,
                    events: &[],
                    transport: Transport::default(),
                    harmony: None,
                    pool: &pool,
                };
                p.process(&mut cx);
            }
            history.extend_from_slice(&outs[1]);
            assert!(
                outs[0].iter().all(|x| *x == 0.0),
                "only the chosen output plays"
            );
        }
        let rec = res.take().expect("finished");
        assert_eq!(rec[0].len(), 1300);
        for (i, s) in signal.iter().enumerate() {
            assert_eq!(rec[0][i + delay], *s);
        }
        assert!(res.status.finished.load(Relaxed));
        assert!((res.status.peak() - 0.5).abs() < 0.01);
    }
}
