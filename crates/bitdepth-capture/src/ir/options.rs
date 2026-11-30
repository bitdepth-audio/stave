//! **Options** for an impulse-response capture.

use super::Normalize;

/// How the sweeps are made and the response is cut.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Options {
    /// Sweep start, Hz.
    pub start_hz: f64,
    /// Sweep end, Hz (below Nyquist).
    pub end_hz: f64,
    /// One sweep's length, seconds.
    pub sweep_seconds: f64,
    /// Silence after each sweep, seconds: the longest response captured
    /// (set it past the device's decay).
    pub tail_seconds: f64,
    /// Raised-cosine fade at the sweep's start, seconds.
    pub fade_in_seconds: f64,
    /// Raised-cosine fade at the sweep's end, seconds.
    pub fade_out_seconds: f64,
    /// Sweeps played back to back (at least 2: repeatability needs two).
    pub repetitions: usize,
    /// The sweep's peak level, dBFS.
    pub level_dbfs: f64,
    /// Frames kept before the onset, at least (the analysis keeps more
    /// if the band-limited pulse rings longer before its peak).
    pub preroll_frames: usize,
    /// The first arrival is the first frame within this many dB of the
    /// response's peak; the onset is that arrival's own peak (ISO 3382
    /// uses 20 for the threshold; 15 stays clear of the band-limited
    /// pulse's side lobes).
    pub onset_db: f64,
    /// The interface's own round trip, frames: subtracted from the onset
    /// to give the device's latency.
    pub round_trip_frames: usize,
    /// The largest onset difference between the first and last pass, in
    /// frames, before the capture is refused as clock drift.
    pub max_drift_frames: f64,
    pub normalize: Normalize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            start_hz: 20.0,
            end_hz: 20_000.0,
            sweep_seconds: 10.0,
            tail_seconds: 4.0,
            fade_in_seconds: 0.05,
            fade_out_seconds: 0.005,
            repetitions: 3,
            level_dbfs: -12.0,
            preroll_frames: 8,
            onset_db: 15.0,
            round_trip_frames: 0,
            max_drift_frames: 1.0,
            normalize: Normalize::None,
        }
    }
}

impl Options {
    /// Check the options at `sample_rate`.
    pub fn validate(&self, sample_rate: u32) -> Result<(), String> {
        let nyquist = f64::from(sample_rate) / 2.0;
        let finite = [
            self.start_hz,
            self.end_hz,
            self.sweep_seconds,
            self.tail_seconds,
            self.fade_in_seconds,
            self.fade_out_seconds,
            self.level_dbfs,
            self.onset_db,
            self.max_drift_frames,
        ];
        if finite.iter().any(|v| !v.is_finite()) {
            return Err("ir options: every number must be finite".into());
        }
        if sample_rate < 8_000 {
            return Err(format!(
                "ir options: sample rate {sample_rate} is below 8000"
            ));
        }
        if !(self.start_hz > 0.0 && self.start_hz < self.end_hz && self.end_hz < nyquist) {
            return Err(format!(
                "ir options: need 0 < start_hz ({}) < end_hz ({}) < Nyquist ({nyquist})",
                self.start_hz, self.end_hz
            ));
        }
        if self.sweep_seconds < 0.5 || self.tail_seconds < 0.1 {
            return Err("ir options: sweep at least 0.5 s, tail at least 0.1 s".into());
        }
        if self.fade_in_seconds < 0.0
            || self.fade_out_seconds < 0.0
            || self.fade_in_seconds + self.fade_out_seconds > self.sweep_seconds / 4.0
        {
            return Err(
                "ir options: fades must be non-negative and together under a quarter of the sweep"
                    .into(),
            );
        }
        if self.repetitions < 2 {
            return Err(
                "ir options: at least 2 repetitions (repeatability is measured between passes)"
                    .into(),
            );
        }
        if self.level_dbfs > 0.0 {
            return Err(format!(
                "ir options: level {} dBFS is above full scale",
                self.level_dbfs
            ));
        }
        if self.onset_db <= 0.0 || self.max_drift_frames < 0.0 {
            return Err(
                "ir options: onset_db must be positive and max_drift_frames non-negative".into(),
            );
        }
        self.normalize.validate()
    }
}
