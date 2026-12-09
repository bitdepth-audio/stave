//! Reported IO latency per direction, fixed for the life of a stream.
//!
//! The fields are named for the HAL's properties, which macOS reports.
//! On Windows and Linux they hold what the stream measured as it opened
//! (the `host` module says how); the sum means the same.
//!
//! Apple's HAL timing: `IOProc time + safety offset + buffer + device
//! latency (+ stream latency) = DAC time` for output, mirrored for input.
//! Sources disagree about whether the safety offset shows up in a
//! measured loopback (it guards clock-estimate drift, not scheduling), so
//! the components stay separate: validate against a loopback before
//! trusting the sum for record-offset compensation.

/// One direction's latency, all in frames at the stream's rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectionLatency {
    /// macOS: `kAudioDevicePropertyLatency` for this scope. Windows,
    /// Linux: what the host's timestamps add to the block.
    pub device: u32,
    /// macOS: `kAudioDevicePropertySafetyOffset` for this scope.
    /// Windows, Linux: the cushion the input's ring is held at.
    pub safety_offset: u32,
    /// The IO buffer (Windows, Linux: the device's own block).
    pub buffer: u32,
    /// macOS: `kAudioStreamPropertyLatency` of the scope's first
    /// stream. Windows, Linux: 0.
    pub stream: u32,
}

impl DirectionLatency {
    pub fn total_frames(&self) -> u32 {
        self.device + self.safety_offset + self.buffer + self.stream
    }

    pub fn millis(&self, sample_rate: f64) -> f64 {
        self.total_frames() as f64 * 1000.0 / sample_rate
    }
}

/// Both directions plus the rate they are measured at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Latencies {
    pub sample_rate: f64,
    /// `None` for an output-only stream.
    pub input: Option<DirectionLatency>,
    pub output: DirectionLatency,
}

impl Latencies {
    /// Input + output, in frames: what a monitored signal takes from
    /// the converter in to the converter out.
    pub fn round_trip_frames(&self) -> Option<u32> {
        self.input
            .map(|i| i.total_frames() + self.output.total_frames())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_components() {
        let out = DirectionLatency {
            device: 24,
            safety_offset: 16,
            buffer: 64,
            stream: 0,
        };
        let inp = DirectionLatency {
            device: 40,
            safety_offset: 8,
            buffer: 64,
            stream: 2,
        };
        assert_eq!(out.total_frames(), 104);
        assert!((out.millis(48000.0) - 104.0 / 48.0).abs() < 1e-9);
        let l = Latencies {
            sample_rate: 48000.0,
            input: Some(inp),
            output: out,
        };
        assert_eq!(l.round_trip_frames(), Some(218));
        assert_eq!(Latencies { input: None, ..l }.round_trip_frames(), None);
    }
}
