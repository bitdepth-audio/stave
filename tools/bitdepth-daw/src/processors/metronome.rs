//! The metronome: a short click on every beat of the meter while the
//! transport plays, accented on each bar's downbeat. Clicks land on the
//! exact sample of the beat, and follow locates and loops (a click fires
//! whenever playback enters a new beat).

use bitdepth_engine::{EventKind, ProcessContext, Processor};

/// Click length and level.
const DECAY_S: f64 = 0.03;
const LEVEL: f32 = 0.35;
const SILENCE: f32 = 0.000_001;

pub struct Metronome {
    on: bool,
    /// Clicks per bar, and quarter notes per click (4 / the meter's note value).
    per_bar: u32,
    click_beats: f64,
    sample_rate: f64,
    /// The beat index last clicked, and the click's phase, pitch and level.
    last: Option<i64>,
    phase: f32,
    freq: f32,
    amp: f32,
    decay: f32,
}

impl Metronome {
    /// 1 = clicking (param 0).
    pub const ON: u32 = 0;
    /// Beats per bar (param 1).
    pub const PER_BAR: u32 = 1;
    /// The meter's note value: 4 = quarter-note clicks, 8 = eighths (param 2).
    pub const NOTE: u32 = 2;

    pub fn new(on: bool, per_bar: u32, note: u32) -> Self {
        Metronome {
            on,
            per_bar: per_bar.max(1),
            click_beats: 4.0 / f64::from(note.max(1)),
            sample_rate: 48_000.0,
            last: None,
            phase: 0.0,
            freq: 0.0,
            amp: 0.0,
            decay: 0.0,
        }
    }
}

impl Processor for Metronome {
    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.decay = (-1.0 / (DECAY_S * sample_rate)).exp() as f32;
    }

    fn tail(&self) -> Option<u32> {
        // This generator has no input to wake it on the next beat or transport start.
        if self.on || self.amp > SILENCE {
            None
        } else {
            Some(0)
        }
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        for e in cx.events {
            if let EventKind::Param { index, value } = e.kind {
                match index {
                    Self::ON => self.on = value > 0.5,
                    Self::PER_BAR => self.per_bar = (value as u32).max(1),
                    Self::NOTE => self.click_beats = 4.0 / value.max(1.0),
                    _ => {}
                }
            }
        }
        let t = cx.transport;
        let ticking = self.on && t.playing;
        if !ticking {
            self.last = None;
            if self.amp <= SILENCE {
                self.amp = 0.0;
                for out in cx.outputs.iter_mut() {
                    out[..cx.frames].fill(0.0);
                }
                return;
            }
        }
        let (beat0, step) = (
            t.beat(self.sample_rate),
            t.beats_per_frame(self.sample_rate),
        );
        let tau = std::f32::consts::TAU / self.sample_rate as f32;
        for i in 0..cx.frames {
            if ticking {
                let k = ((beat0 + i as f64 * step) / self.click_beats + 1e-9).floor() as i64;
                if self.last != Some(k) {
                    self.last = Some(k);
                    self.freq = if k.rem_euclid(i64::from(self.per_bar)) == 0 {
                        1760.0
                    } else {
                        1320.0
                    };
                    self.phase = 0.0;
                    self.amp = LEVEL;
                }
            }
            let x = self.phase.sin() * self.amp;
            self.phase += self.freq * tau;
            self.amp *= self.decay;
            for out in cx.outputs.iter_mut() {
                out[i] = x;
            }
        }
    }
}
