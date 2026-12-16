//! The driver's recovery rules as pure functions: what a batch of device
//! events asks for, which devices to fall back to, and how to adjust a
//! configuration a device refused.

use super::DriverStatus;
use crate::config::StreamConfig;
use crate::device_event::DeviceEvent;
use crate::device_info::{same_rate, DeviceId};
use crate::error::{Error, Result};

/// What the driver should do after a batch of events.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    Nothing,
    /// The running stream lost `lost`: reopen on fallback devices.
    Recover {
        lost: DeviceId,
    },
    /// Lost and the devices changed: try the fallback devices again.
    Retry,
    /// The running clock moved to this rate: reopen at it.
    FollowRate(f64),
}

/// The running stream as the planner sees it.
pub(crate) struct Running {
    pub alive: bool,
    pub rate: f64,
}

/// Decide what `events` ask for, given the driver's `status`, its stream
/// (if running) and which devices are alive.
pub(crate) fn plan(
    status: &DriverStatus,
    stream: Option<Running>,
    events: &[DeviceEvent],
    alive: impl Fn(DeviceId) -> bool,
) -> Action {
    let devices_moved = events.iter().any(|e| {
        matches!(
            e,
            DeviceEvent::DevicesChanged
                | DeviceEvent::DefaultInputChanged
                | DeviceEvent::DefaultOutputChanged
        )
    });
    match (status, stream) {
        (DriverStatus::Running(cfg), Some(s)) => {
            let reported = events.iter().find_map(|e| match e {
                DeviceEvent::DeviceLost(id) => Some(*id),
                _ => None,
            });
            let missing = || {
                let used = std::iter::once(cfg.output).chain(cfg.input);
                used.into_iter().find(|&d| !alive(d))
            };
            let listed = events.contains(&DeviceEvent::DevicesChanged);
            if let Some(lost) = reported.or_else(|| (!s.alive || listed).then(missing).flatten()) {
                return Action::Recover { lost };
            }
            if !s.alive {
                return Action::Recover { lost: cfg.output };
            }
            let rate = events.iter().rev().find_map(|e| match e {
                DeviceEvent::RateChanged { rate, .. } => Some(*rate),
                _ => None,
            });
            match rate {
                Some(r) if !same_rate(r, s.rate) => Action::FollowRate(r),
                _ => Action::Nothing,
            }
        }
        (DriverStatus::Lost { .. }, _) if devices_moved => Action::Retry,
        _ => Action::Nothing,
    }
}

/// `wanted` with each dead device replaced by the system default for its
/// direction. An input with no live replacement is dropped (output only);
/// an output with none is an error.
pub(crate) fn fallback(
    wanted: &StreamConfig,
    alive: impl Fn(DeviceId) -> bool,
    default: impl Fn(bool) -> Result<DeviceId>,
) -> Result<StreamConfig> {
    let pick = |id: DeviceId, input: bool| if alive(id) { Ok(id) } else { default(input) };
    Ok(StreamConfig {
        output: pick(wanted.output, false)?,
        input: wanted.input.and_then(|i| pick(i, true).ok()),
        ..*wanted
    })
}

/// A configuration the devices may accept after they refused `cfg`
/// with `err`: the output's own rate; then, if it is the input that
/// cannot run at that rate, no input (one clock drives both, and nothing
/// resamples); or the nearest buffer size the device supports. Each
/// step gives something up for good, so a run of them ends.
pub(crate) fn adjust(cfg: &StreamConfig, err: &Error) -> Option<StreamConfig> {
    match err {
        Error::SampleRateUnsupported { device, .. }
        | Error::SampleRateNotApplied { device, .. } => {
            if cfg.sample_rate.is_some() {
                Some(StreamConfig {
                    sample_rate: None,
                    ..*cfg
                })
            } else if cfg.input == Some(*device) {
                Some(StreamConfig {
                    input: None,
                    ..*cfg
                })
            } else {
                None
            }
        }
        Error::BufferSizeOutOfRange { min, max, .. } => {
            let frames = cfg.buffer_frames.clamp(*min, *max);
            (frames != cfg.buffer_frames).then_some(StreamConfig {
                buffer_frames: frames,
                ..*cfg
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: DeviceId = DeviceId(10);
    const IN: DeviceId = DeviceId(20);

    fn cfg() -> StreamConfig {
        StreamConfig {
            input: Some(IN),
            output: OUT,
            sample_rate: Some(48_000.0),
            buffer_frames: 64,
        }
    }

    fn running(alive: bool) -> Option<Running> {
        Some(Running {
            alive,
            rate: 48_000.0,
        })
    }

    #[test]
    fn running_stream_recovers_from_loss() {
        let st = DriverStatus::Running(cfg());
        let all = |_| true;
        assert_eq!(plan(&st, running(true), &[], all), Action::Nothing);
        let ev = [DeviceEvent::DeviceLost(IN)];
        assert_eq!(
            plan(&st, running(false), &ev, all),
            Action::Recover { lost: IN }
        );
        // A dead stream with no event names the dead device it uses...
        assert_eq!(
            plan(&st, running(false), &[], |d| d != OUT),
            Action::Recover { lost: OUT }
        );
        // ...or the output if the HAL says everything is alive.
        assert_eq!(
            plan(&st, running(false), &[], all),
            Action::Recover { lost: OUT }
        );
        // A device-list change that removed a used device is a loss too.
        let ev = [DeviceEvent::DevicesChanged];
        assert_eq!(
            plan(&st, running(true), &ev, |d| d != IN),
            Action::Recover { lost: IN }
        );
        assert_eq!(plan(&st, running(true), &ev, all), Action::Nothing);
    }

    #[test]
    fn rate_moves_are_followed_once() {
        let st = DriverStatus::Running(cfg());
        let rate = |r| DeviceEvent::RateChanged {
            device: OUT,
            rate: r,
        };
        let ev = [rate(44_100.0), rate(96_000.0)];
        assert_eq!(
            plan(&st, running(true), &ev, |_| true),
            Action::FollowRate(96_000.0)
        );
        assert_eq!(
            plan(&st, running(true), &[rate(48_000.0)], |_| true),
            Action::Nothing
        );
        // Loss wins over a rate move in the same batch.
        let ev = [rate(44_100.0), DeviceEvent::DeviceLost(OUT)];
        assert_eq!(
            plan(&st, running(false), &ev, |_| true),
            Action::Recover { lost: OUT }
        );
    }

    #[test]
    fn lost_driver_retries_only_when_devices_move() {
        let st = DriverStatus::Lost {
            device: OUT,
            error: Error::NoDefaultDevice { input: false },
        };
        assert_eq!(plan(&st, None, &[], |_| true), Action::Nothing);
        for e in [
            DeviceEvent::DevicesChanged,
            DeviceEvent::DefaultOutputChanged,
            DeviceEvent::DefaultInputChanged,
        ] {
            assert_eq!(plan(&st, None, &[e], |_| true), Action::Retry);
        }
        assert_eq!(
            plan(
                &DriverStatus::Stopped,
                None,
                &[DeviceEvent::DevicesChanged],
                |_| true
            ),
            Action::Nothing
        );
    }

    #[test]
    fn fallback_keeps_live_devices_and_replaces_dead_ones() {
        let defaults = |input: bool| Ok(if input { DeviceId(2) } else { DeviceId(1) });
        assert_eq!(fallback(&cfg(), |_| true, defaults).unwrap(), cfg());
        let f = fallback(&cfg(), |d| d != OUT, defaults).unwrap();
        assert_eq!((f.output, f.input), (DeviceId(1), Some(IN)));
        let f = fallback(&cfg(), |d| d != IN, defaults).unwrap();
        assert_eq!((f.output, f.input), (OUT, Some(DeviceId(2))));
        assert_eq!((f.sample_rate, f.buffer_frames), (Some(48_000.0), 64));
        // No default input: output only. No default output: an error.
        let no_input = |input: bool| {
            if input {
                Err(Error::NoDefaultDevice { input })
            } else {
                Ok(DeviceId(1))
            }
        };
        assert_eq!(fallback(&cfg(), |_| false, no_input).unwrap().input, None);
        let none = |input: bool| Err(Error::NoDefaultDevice { input });
        assert_eq!(
            fallback(&cfg(), |_| false, none),
            Err(Error::NoDefaultDevice { input: false })
        );
    }

    #[test]
    fn adjust_drops_the_rate_or_clamps_the_buffer() {
        let rate_err = Error::SampleRateUnsupported {
            device: OUT,
            requested: 48_000.0,
            available: vec![(44_100.0, 44_100.0)],
        };
        assert_eq!(adjust(&cfg(), &rate_err).unwrap().sample_rate, None);
        let no_rate = StreamConfig {
            sample_rate: None,
            ..cfg()
        };
        assert_eq!(adjust(&no_rate, &rate_err), None);
        assert_eq!(adjust(&cfg(), &rate_err).unwrap().input, Some(IN));
        let buf_err = Error::BufferSizeOutOfRange {
            device: OUT,
            requested: 64,
            min: 128,
            max: 4096,
        };
        assert_eq!(adjust(&cfg(), &buf_err).unwrap().buffer_frames, 128);
        assert_eq!(adjust(&cfg(), &Error::NotRunning), None);
    }

    /// A 16 kHz microphone beside 48 kHz speakers, as WASAPI shared mode
    /// has them: each endpoint runs at its own mix rate and no other.
    #[test]
    fn an_input_that_cannot_run_at_the_outputs_rate_is_dropped() {
        let refused = |device| Error::SampleRateUnsupported {
            device,
            requested: 48_000.0,
            available: vec![(16_000.0, 16_000.0)],
        };
        // A rate that was asked for goes first: the output's own may suit both.
        let own = adjust(&cfg(), &refused(IN)).unwrap();
        assert_eq!((own.sample_rate, own.input), (None, Some(IN)));
        // Refused again at the output's own rate, the input goes.
        let alone = adjust(&own, &refused(IN)).unwrap();
        assert_eq!(
            alone,
            StreamConfig {
                input: None,
                sample_rate: None,
                ..cfg()
            }
        );
        // And then nothing is left to give up.
        assert_eq!(adjust(&alone, &refused(OUT)), None);
        assert_eq!(adjust(&alone, &refused(IN)), None);
        // The output refusing its own rate is not the input's doing.
        assert_eq!(adjust(&own, &refused(OUT)), None);
        // A rate that was set and did not take is the same refusal.
        let unapplied = Error::SampleRateNotApplied {
            device: IN,
            requested: 48_000.0,
            actual: 44_100.0,
        };
        assert_eq!(adjust(&own, &unapplied), Some(alone));
        // One device serving both directions, whose input side refuses.
        let one = StreamConfig {
            input: Some(OUT),
            sample_rate: None,
            ..cfg()
        };
        assert_eq!(adjust(&one, &refused(OUT)).unwrap().input, None);
    }

    #[test]
    fn adjusting_ends_whatever_the_devices_refuse() {
        let errors = [
            Error::SampleRateUnsupported {
                device: IN,
                requested: 48_000.0,
                available: Vec::new(),
            },
            Error::SampleRateNotApplied {
                device: OUT,
                requested: 48_000.0,
                actual: 44_100.0,
            },
            Error::BufferSizeOutOfRange {
                device: OUT,
                requested: 64,
                min: 128,
                max: 4096,
            },
        ];
        // Whichever error each attempt meets, there is no fourth adjustment.
        for first in &errors {
            for second in &errors {
                for third in &errors {
                    let mut config = Some(cfg());
                    for error in [first, second, third, first, second, third] {
                        config = config.and_then(|c| adjust(&c, error));
                    }
                    assert_eq!(config, None, "{first:?}, {second:?}, {third:?}");
                }
            }
        }
    }
}
