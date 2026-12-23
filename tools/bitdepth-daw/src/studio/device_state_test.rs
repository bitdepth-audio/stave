//! The device machine: every transition, and the checks every machine runs.

use super::device_state::{
    DeviceEffect, DeviceEvent as E, DeviceFailure, DeviceMachine, DeviceState as S,
};
use super::notice::{Domain, Level};
use super::{Studio, MACOS};
use stave_machine::{check, Machine, Step};

fn open(rig: &str) -> S {
    S::Open { rig: rig.into() }
}
fn failed_open(why: &str) -> S {
    S::Failed {
        reason: DeviceFailure::Open(why.into()),
    }
}
fn lost(why: &str) -> S {
    S::Failed {
        reason: DeviceFailure::Lost(why.into()),
    }
}
fn opened(rig: &str) -> E {
    E::Opened { rig: rig.into() }
}

#[test]
fn the_device_machine_is_total_reachable_and_returns_to_opening() {
    check::total::<DeviceMachine>();
    check::reachable::<DeviceMachine>();
    check::returns_home::<DeviceMachine>();
}

#[test]
fn every_transition() {
    let notify = || vec![DeviceEffect::Notify];
    // (from, event, to, whether the window is woken)
    let moves = [
        (S::Opening, opened("Speakers"), open("Speakers"), true),
        (
            S::Opening,
            E::CouldNotOpen("busy".into()),
            failed_open("busy"),
            true,
        ),
        (S::Opening, E::Reopen, S::Opening, false),
        (open("Speakers"), E::Reopen, S::Opening, true),
        // The device moved (a default-device change, an unplug followed).
        (
            open("Speakers"),
            opened("Headphones"),
            open("Headphones"),
            true,
        ),
        (
            open("Speakers"),
            opened("Speakers"),
            open("Speakers"),
            false,
        ),
        (
            open("Speakers"),
            E::Lost("unplugged".into()),
            lost("unplugged"),
            true,
        ),
        (
            failed_open("busy"),
            opened("Speakers"),
            open("Speakers"),
            true,
        ),
        // A retry that fails the same way says nothing new.
        (
            failed_open("busy"),
            E::CouldNotOpen("busy".into()),
            failed_open("busy"),
            false,
        ),
        (
            failed_open("busy"),
            E::CouldNotOpen("gone".into()),
            failed_open("gone"),
            true,
        ),
        (failed_open("busy"), E::Reopen, S::Opening, true),
        (
            failed_open("busy"),
            E::Lost("unplugged".into()),
            lost("unplugged"),
            true,
        ),
        (
            lost("unplugged"),
            opened("Speakers"),
            open("Speakers"),
            true,
        ),
        (
            lost("unplugged"),
            E::CouldNotOpen("busy".into()),
            failed_open("busy"),
            true,
        ),
        (
            lost("unplugged"),
            E::Lost("unplugged".into()),
            lost("unplugged"),
            false,
        ),
        (lost("unplugged"), E::Reopen, S::Opening, true),
    ];
    for (from, event, to, woken) in moves {
        let step = DeviceMachine::step(&from, &event)
            .unwrap_or_else(|c| panic!("{from:?} refused {event:?}: {c}"));
        let effects = if woken { notify() } else { vec![] };
        assert_eq!(step, Step { next: to, effects }, "{from:?} + {event:?}");
    }
}

#[test]
fn an_open_device_cannot_fail_to_open_and_an_opening_one_cannot_be_lost() {
    let c = DeviceMachine::step(&open("Speakers"), &E::CouldNotOpen("busy".into())).unwrap_err();
    assert_eq!(c.state, open("Speakers"));
    let c = DeviceMachine::step(&S::Opening, &E::Lost("unplugged".into())).unwrap_err();
    assert_eq!(c.reason, "no device is open to lose");
}

#[test]
fn a_launch_that_fails_then_opens() {
    let (state, effects) = check::run::<DeviceMachine>(&[
        E::CouldNotOpen("busy".into()),
        E::CouldNotOpen("busy".into()),
        opened("Speakers"),
    ])
    .unwrap();
    assert_eq!(state, open("Speakers"));
    assert_eq!(effects, vec![DeviceEffect::Notify, DeviceEffect::Notify]);
}

#[test]
fn only_a_failed_open_on_macos_carries_the_microphone_hint() {
    let busy = DeviceFailure::Open("busy".into());
    assert_eq!(
        busy.text(true),
        "could not open the audio device, retrying: busy \
         (allow Bitdepth in System Settings → Privacy & Security → Microphone)"
    );
    assert_eq!(
        busy.text(false),
        "could not open the audio device, retrying: busy"
    );
    let gone = DeviceFailure::Lost("the audio device went away: unplugged".into());
    assert_eq!(gone.hint(true), None);
    assert_eq!(gone.text(true), "the audio device went away: unplugged");
    assert_eq!(S::Opening.as_str(), "opening");
    assert_eq!(open("x").as_str(), "open");
    assert_eq!(failed_open("x").as_str(), "failed");
}

/// The state's `error` and `status`, as the API reports them.
fn said(s: &Studio) -> (Option<&str>, Option<&str>) {
    (
        s.notices.problem().map(|n| n.text.as_str()),
        s.notices.status().map(|n| n.text.as_str()),
    )
}

#[test]
fn the_studio_reports_opening_as_a_status_and_a_failure_as_its_error() {
    let mut s = Studio::empty(std::env::temp_dir());
    let opening = Some(S::opening_notice(MACOS));
    // Opening is the initial state: the launch's first open says so too.
    s.device_event(E::Reopen);
    assert_eq!((&s.device, said(&s)), (&S::Opening, (None, opening)));
    s.device_event(E::CouldNotOpen("busy".into()));
    let busy = DeviceFailure::Open("busy".into()).text(MACOS);
    assert_eq!(said(&s), (Some(busy.as_str()), None));
    // Opening again is not an error: the failure goes with the state.
    s.device_event(E::Reopen);
    assert_eq!((&s.device, said(&s)), (&S::Opening, (None, opening)));
    s.device_event(opened("Speakers"));
    assert_eq!((&s.device, said(&s)), (&open("Speakers"), (None, None)));
    // Lost and recovered: the failure shows, then goes.
    s.device_event(E::Lost("the audio device went away".into()));
    assert_eq!(said(&s), (Some("the audio device went away"), None));
    s.device_event(opened("Speakers"));
    assert_eq!(said(&s), (None, None));
    // A device notice raised while open (an input that could not run)
    // stays while the device stays open.
    s.notices
        .raise(Domain::Device, Level::Warning, "the input is off");
    s.device_event(opened("Speakers"));
    assert_eq!(said(&s), (Some("the input is off"), None));
    // Another domain's failure is not the device's to clear.
    s.notices.fail(Domain::Project, "could not save");
    s.device_event(E::Lost("unplugged".into()));
    s.device_event(opened("Speakers"));
    assert_eq!(said(&s), (Some("could not save"), None));
    // A refused event is reported, and the state kept.
    s.device_event(E::CouldNotOpen("busy".into()));
    assert_eq!(s.device, open("Speakers"));
    assert!(s
        .notices
        .error_in(Domain::Device)
        .is_some_and(|e| e.contains("the device is open")));
}
