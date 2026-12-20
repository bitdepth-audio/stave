//! What the session is doing: one thing at a time. Every change goes
//! through [`ActivityMachine`], a [`stave_machine::Machine`]: a pure step that
//! returns the next activity and the effects to perform (stop playback
//! first, release a capture's probe), or a typed refusal.

use stave_machine::{refuse, Conflict, Machine, Step};

/// The session's one activity (transport, capture or render).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Activity {
    #[default]
    Idle,
    Playing,
    Recording,
    Capturing,
    Rendering,
}

impl Activity {
    /// The name `/api/state` reports as `busy` (idle is the empty string),
    /// which is also how messages name what is running.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Playing => "playing",
            Self::Recording => "recording",
            Self::Capturing => "capturing",
            Self::Rendering => "rendering",
        }
    }

    /// Whether the session may go from this activity straight to `next`:
    /// anything starts from idle and ends in idle, and nothing else is a
    /// step (record while playing stops first, as does a render).
    pub const fn can_become(self, next: Activity) -> bool {
        match (self, next) {
            (Self::Idle, Self::Playing | Self::Recording | Self::Capturing | Self::Rendering)
            | (Self::Playing | Self::Recording | Self::Capturing | Self::Rendering, Self::Idle) => {
                true
            }
            (Self::Idle, Self::Idle)
            | (
                Self::Playing | Self::Recording | Self::Capturing | Self::Rendering,
                Self::Playing | Self::Recording | Self::Capturing | Self::Rendering,
            ) => false,
        }
    }

    pub const fn is_idle(self) -> bool {
        matches!(self, Self::Idle)
    }
    pub const fn is_playing(self) -> bool {
        matches!(self, Self::Playing)
    }
    pub const fn is_recording(self) -> bool {
        matches!(self, Self::Recording)
    }
    pub const fn is_capturing(self) -> bool {
        matches!(self, Self::Capturing)
    }
    pub const fn is_rendering(self) -> bool {
        matches!(self, Self::Rendering)
    }
    /// The playhead is moving through the session.
    pub const fn is_transport(self) -> bool {
        match self {
            Self::Playing | Self::Recording => true,
            Self::Idle | Self::Capturing | Self::Rendering => false,
        }
    }
    /// Edits that rebuild or rewind the session wait for this to end.
    pub const fn blocks_edit(self) -> bool {
        match self {
            Self::Recording | Self::Rendering | Self::Capturing => true,
            Self::Idle | Self::Playing => false,
        }
    }
}

/// What can happen to the session's activity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActivityEvent {
    Play,
    /// Record onto armed tracks; while playing, punch in where it is.
    Record,
    Capture,
    /// Render (bounce, freeze, export); playback stops for it.
    Render,
    /// A render handed the rig back (finished, failed or cancelled).
    Finished,
    /// The user stopped (or the device went away).
    Stop,
}

/// Side effects of an activity change, performed by `Studio::apply`
/// before the new activity is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActivityEffect {
    /// Stop playback (and close a take) first.
    Halt,
    /// A capture's probe leaves the engine.
    ReleaseProbe,
}

/// A refused activity change.
pub type ActivityConflict = Conflict<Activity, ActivityEvent>;

/// The activity machine.
pub struct ActivityMachine;

const ALL_ACTIVITIES: [Activity; 5] = [
    Activity::Idle,
    Activity::Playing,
    Activity::Recording,
    Activity::Capturing,
    Activity::Rendering,
];

fn busy(a: Activity) -> &'static str {
    match a {
        Activity::Idle => "idle",
        Activity::Playing => "already playing",
        Activity::Recording => "already recording",
        Activity::Capturing => "already capturing",
        Activity::Rendering => "already rendering",
    }
}

impl Machine for ActivityMachine {
    type State = Activity;
    type Event = ActivityEvent;
    type Effect = ActivityEffect;

    fn step(
        a: &Activity,
        e: &ActivityEvent,
    ) -> Result<Step<Activity, ActivityEffect>, ActivityConflict> {
        use Activity as A;
        use ActivityEffect as F;
        use ActivityEvent as E;
        Ok(match (*a, *e) {
            (A::Idle, E::Play) => Step::to(A::Playing),
            (A::Idle, E::Record) => Step::to(A::Recording),
            (A::Playing, E::Record) => Step::with(A::Recording, [F::Halt]),
            (A::Idle, E::Capture) => Step::to(A::Capturing),
            (A::Idle, E::Render) => Step::to(A::Rendering),
            (A::Playing, E::Render) => Step::with(A::Rendering, [F::Halt]),
            (A::Rendering, E::Finished) => Step::to(A::Idle),
            (A::Playing | A::Recording, E::Stop) => Step::to(A::Idle),
            (A::Capturing, E::Stop) => Step::with(A::Idle, [F::ReleaseProbe]),
            (A::Idle, E::Stop) => Step::to(A::Idle),
            (A::Rendering, E::Stop) => {
                return Err(refuse(
                    a,
                    e,
                    "a render stops by finishing or being cancelled",
                ))
            }
            (_, E::Finished) => return Err(refuse(a, e, "nothing is rendering")),
            (busy_now, E::Play | E::Record | E::Capture | E::Render) => {
                return Err(refuse(a, e, busy(busy_now)))
            }
        })
    }

    fn initial() -> Activity {
        Activity::Idle
    }

    fn states() -> Vec<Activity> {
        ALL_ACTIVITIES.to_vec()
    }

    fn events() -> Vec<ActivityEvent> {
        use ActivityEvent::*;
        vec![Play, Record, Capture, Render, Finished, Stop]
    }
}

#[cfg(test)]
mod tests {
    use super::Activity::{self, *};

    const ALL: [Activity; 5] = [Idle, Playing, Recording, Capturing, Rendering];

    #[test]
    fn every_activity_starts_from_idle_and_ends_in_idle() {
        let allowed: Vec<(Activity, Activity)> = ALL
            .iter()
            .flat_map(|&a| ALL.iter().map(move |&b| (a, b)))
            .filter(|&(a, b)| a.can_become(b))
            .collect();
        assert_eq!(
            allowed,
            [
                (Idle, Playing),
                (Idle, Recording),
                (Idle, Capturing),
                (Idle, Rendering),
                (Playing, Idle),
                (Recording, Idle),
                (Capturing, Idle),
                (Rendering, Idle),
            ]
        );
    }

    #[test]
    fn the_api_names_are_the_ones_its_readers_compare_against() {
        // scripts/bitdepth-smoke.sh, bloom-mcp and the voice actions read these.
        assert_eq!(
            ALL.map(Activity::as_str),
            ["", "playing", "recording", "capturing", "rendering"]
        );
    }

    #[test]
    fn the_transport_machine_is_total_reachable_and_always_returns_to_idle() {
        use stave_machine::check;
        check::total::<super::ActivityMachine>();
        check::reachable::<super::ActivityMachine>();
        check::returns_home::<super::ActivityMachine>();
    }

    /// The machine never allows a move `can_become` forbids, apart from
    /// the two that stop playback first (punch-in, render while playing).
    #[test]
    fn the_machine_agrees_with_can_become() {
        use super::{ActivityEffect, ActivityEvent, ActivityMachine};
        use stave_machine::Machine;
        for a in ALL {
            for e in ActivityMachine::events() {
                if let Ok(step) = ActivityMachine::step(&a, &e) {
                    let direct = a.can_become(step.next) || a == step.next;
                    let halted =
                        step.effects.contains(&ActivityEffect::Halt) && Idle.can_become(step.next);
                    assert!(direct || halted, "{a:?} + {e:?} -> {:?}", step.next);
                }
            }
        }
        let refused = ActivityMachine::step(&Recording, &ActivityEvent::Play).unwrap_err();
        assert_eq!(refused.reason, "already recording");
    }
}
