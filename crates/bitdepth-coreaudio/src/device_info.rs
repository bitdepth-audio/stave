//! What a device is: identity, channel counts, clock and buffer limits.

/// Names a device for as long as this process runs and the device is
/// there. macOS: the HAL's `AudioObjectID`, which a replugged device
/// does not keep. Windows, Linux: a number this process gives each
/// device uid the first time it lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(pub u32);

/// An inclusive buffer-size range in frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferRange {
    pub min: u32,
    pub max: u32,
}

impl BufferRange {
    pub fn contains(&self, frames: u32) -> bool {
        (self.min..=self.max).contains(&frames)
    }
}

/// One device as the system describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: DeviceId,
    /// What to remember a device by between runs. macOS: the HAL's
    /// device UID, persistent across reboots and replugs. Windows,
    /// Linux: the device's name, numbered from the second of that name
    /// ("USB Audio #2"), so two identical interfaces can swap uids from
    /// one run to the next.
    pub uid: String,
    pub name: String,
    pub input_channels: u32,
    pub output_channels: u32,
    /// Each channel's name as the driver labels it ("MIC/LINE 1", "MON L"),
    /// empty where it gives none (always, on Windows and Linux).
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
    pub nominal_sample_rate: f64,
    /// Supported nominal rates as `(min, max)` ranges (usually min == max).
    /// WASAPI shared mode: the one rate the system mixes the device at.
    pub sample_rates: Vec<(f64, f64)>,
    pub buffer_frames: BufferRange,
    pub is_default_input: bool,
    pub is_default_output: bool,
}

/// Whether two nominal rates are the same (the HAL reports e.g. 44099.99).
pub(crate) fn same_rate(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

/// Whether `rate` falls in any `(min, max)` range (with 0.5 Hz slack for
/// rates the HAL reports as e.g. 44099.99).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn rate_supported(ranges: &[(f64, f64)], rate: f64) -> bool {
    ranges
        .iter()
        .any(|&(lo, hi)| rate >= lo - 0.5 && rate <= hi + 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_ranges() {
        let r = [(44100.0, 44100.0), (48000.0, 48000.0), (88200.0, 192000.0)];
        assert!(rate_supported(&r, 48000.0));
        assert!(rate_supported(&r, 96000.0));
        assert!(!rate_supported(&r, 32000.0));
        assert!(rate_supported(&[(44099.99, 44099.99)], 44100.0));
    }

    #[test]
    fn buffer_range_inclusive() {
        let r = BufferRange { min: 14, max: 4096 };
        assert!(r.contains(14) && r.contains(4096) && !r.contains(13));
    }
}
