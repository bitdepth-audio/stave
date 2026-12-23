//! Whether the audio device is open: opening (on its own thread, at
//! launch or when the device changes), open, or failed and being retried.
//! Opening is a state the API and window show as such, not an error;
//! `error` carries only a failure.

use stave_machine::{refuse, Machine, Outcome, Step};

/// The audio device's state, as `/api/state` reports it in `device.state`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum DeviceState {
    /// Being opened (macOS holds the first open until its microphone
    /// prompt is answered).
    #[default]
    Opening,
    /// Running; `rig` is its output device's name.
    Open { rig: String },
    /// Not running, and being retried.
    Failed { reason: DeviceFailure },
}

/// Why there is no running device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceFailure {
    /// The device would not open.
    Open(String),
    /// The open device stopped or went away.
    Lost(String),
}

/// What happens to the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    /// An open (or a move to other devices) begins.
    Reopen,
    /// A device runs, called `rig`.
    Opened { rig: String },
    /// The open failed.
    CouldNotOpen(String),
    /// The running device stopped.
    Lost(String),
}

/// What to do for a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceEffect {
    /// The state shown changed: wake the window.
    Notify,
}

pub struct DeviceMachine;

impl Machine for DeviceMachine {
    type State = DeviceState;
    type Event = DeviceEvent;
    type Effect = DeviceEffect;

    fn step(state: &DeviceState, event: &DeviceEvent) -> Outcome<Self> {
        use DeviceEvent as E;
        use DeviceState as S;
        let next = match (state, event) {
            (_, E::Reopen) => S::Opening,
            (_, E::Opened { rig }) => S::Open { rig: rig.clone() },
            (S::Opening | S::Failed { .. }, E::CouldNotOpen(why)) => S::Failed {
                reason: DeviceFailure::Open(why.clone()),
            },
            (S::Open { .. }, E::CouldNotOpen(_)) => {
                return Err(refuse(
                    state,
                    event,
                    "the device is open (a move to another begins with Reopen)",
                ))
            }
            (S::Open { .. } | S::Failed { .. }, E::Lost(why)) => S::Failed {
                reason: DeviceFailure::Lost(why.clone()),
            },
            (S::Opening, E::Lost(_)) => {
                return Err(refuse(state, event, "no device is open to lose"))
            }
        };
        Ok(if next == *state {
            Step::to(next)
        } else {
            Step::with(next, [DeviceEffect::Notify])
        })
    }

    fn initial() -> DeviceState {
        DeviceState::Opening
    }

    fn states() -> Vec<DeviceState> {
        vec![
            DeviceState::Opening,
            DeviceState::Open {
                rig: "Speakers".into(),
            },
            DeviceState::Failed {
                reason: DeviceFailure::Open("busy".into()),
            },
            DeviceState::Failed {
                reason: DeviceFailure::Lost("unplugged".into()),
            },
        ]
    }

    fn events() -> Vec<DeviceEvent> {
        vec![
            DeviceEvent::Reopen,
            DeviceEvent::Opened {
                rig: "Speakers".into(),
            },
            DeviceEvent::CouldNotOpen("busy".into()),
            DeviceEvent::Lost("unplugged".into()),
        ]
    }
}

impl DeviceState {
    /// The name `/api/state` reports as `device.state`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Open { .. } => "open",
            Self::Failed { .. } => "failed",
        }
    }

    /// What the window says while the device opens (not an error).
    pub const fn opening_notice(macos: bool) -> &'static str {
        if macos {
            "waiting for the audio device (if macOS asks, allow Bitdepth to use the microphone)"
        } else {
            "waiting for the audio device"
        }
    }
}

impl DeviceFailure {
    pub fn reason(&self) -> &str {
        match self {
            Self::Open(why) | Self::Lost(why) => why,
        }
    }

    /// What to try, where the platform has a usual cause: on macOS an
    /// open fails if the microphone prompt was refused.
    pub const fn hint(&self, macos: bool) -> Option<&'static str> {
        match self {
            Self::Open(_) if macos => {
                Some("allow Bitdepth in System Settings → Privacy & Security → Microphone")
            }
            Self::Open(_) | Self::Lost(_) => None,
        }
    }

    /// The failure as the state's `error` says it.
    pub fn text(&self, macos: bool) -> String {
        let said = match self {
            Self::Open(why) => format!("could not open the audio device, retrying: {why}"),
            Self::Lost(why) => why.clone(),
        };
        match self.hint(macos) {
            Some(hint) => format!("{said} ({hint})"),
            None => said,
        }
    }
}
