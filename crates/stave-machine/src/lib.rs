//! Finite state machines, the one way Bloom and stave plugins model
//! anything with modes: a transport, a plugin's lifecycle, an editor's
//! interaction, an export job.
//!
//! ```text
//! step(&state, &event) ──▶ Ok(Step { next, effects })   a legal move
//!                      └─▶ Err(Conflict { .. })          a typed refusal
//! ```
//!
//! - **Pure.** [`Machine::step`] decides; it performs nothing. The caller
//!   runs the returned effects in one place, so a test can assert what
//!   would happen without a device, a disk or a plugin.
//! - **Finite and enumerable.** Every machine lists its states and events
//!   ([`Machine::states`], [`Machine::events`]): [`check::total`] runs every
//!   pair, [`check::reachable`] proves no state is dead, and a test can
//!   start from any state directly (no replaying a session to get there).
//! - **Typed refusals.** An illegal move is a [`Conflict`] naming the state
//!   and the event, never a string or a debug assertion; callers map it to
//!   their own error type (an HTTP 409, a greyed-out button).
//!
//! The pattern follows ctrl's resource lifecycles (`Step{next, effects}`,
//! a totality check over sample states × events).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Debug;

/// What a legal move produces: the next state and the side effects to
/// perform (in order).
#[derive(Clone, Debug, PartialEq)]
#[must_use = "a step's effects must be performed and its state kept"]
pub struct Step<S, F> {
    pub next: S,
    pub effects: Vec<F>,
}

impl<S, F> Step<S, F> {
    /// Move to `next` with nothing to do.
    pub fn to(next: S) -> Self {
        Step {
            next,
            effects: Vec::new(),
        }
    }

    /// Move to `next`, performing `effects`.
    pub fn with(next: S, effects: impl IntoIterator<Item = F>) -> Self {
        Step {
            next,
            effects: effects.into_iter().collect(),
        }
    }
}

/// An event the machine refuses in its current state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict<S, E> {
    pub state: S,
    pub event: E,
    /// Why, in words a person reads ("already recording").
    pub reason: &'static str,
}

impl<S: Debug, E: Debug> core::fmt::Display for Conflict<S, E> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} ({:?} refuses {:?})",
            self.reason, self.state, self.event
        )
    }
}

/// What [`Machine::step`] returns: a legal step or a typed refusal.
pub type Outcome<M> = Result<
    Step<<M as Machine>::State, <M as Machine>::Effect>,
    Conflict<<M as Machine>::State, <M as Machine>::Event>,
>;

/// A finite state machine: states, events, effects, and one pure step.
pub trait Machine {
    type State: Clone + Debug + PartialEq;
    type Event: Clone + Debug;
    type Effect: Clone + Debug + PartialEq;

    /// Decide what `event` does in `state`. Pure: no clock, no I/O.
    fn step(state: &Self::State, event: &Self::Event) -> Outcome<Self>
    where
        Self: Sized;

    /// The state a fresh machine starts in.
    fn initial() -> Self::State;

    /// Every state (or, for states carrying data, a sample covering each
    /// variant): what the checks run and what fixtures start from.
    fn states() -> Vec<Self::State>;

    /// Every event (or a sample covering each variant).
    fn events() -> Vec<Self::Event>;
}

/// Refuse `event` in `state` because `reason`.
pub fn refuse<S, E>(state: &S, event: &E, reason: &'static str) -> Conflict<S, E>
where
    S: Clone,
    E: Clone,
{
    Conflict {
        state: state.clone(),
        event: event.clone(),
        reason,
    }
}

/// The checks every machine's tests run (they panic with the offending
/// state and event).
pub mod check {
    use super::*;

    /// Every state × event is a legal step or a typed refusal (the type
    /// guarantees one or the other; this runs them all, so a panic or an
    /// arithmetic overflow in a step shows here), and every step lands
    /// in one of the listed states.
    pub fn total<M: Machine>() {
        let states = M::states();
        for s in &states {
            for e in M::events() {
                if let Ok(step) = M::step(s, &e) {
                    assert!(
                        states.contains(&step.next),
                        "{s:?} + {e:?} → {:?}, which is not among the listed states",
                        step.next
                    );
                }
            }
        }
    }

    /// Every listed state can be reached from the initial one.
    pub fn reachable<M: Machine>() {
        let all = M::states();
        let mut seen = alloc::vec![M::initial()];
        let mut frontier = seen.clone();
        while let Some(s) = frontier.pop() {
            for e in M::events() {
                if let Ok(step) = M::step(&s, &e) {
                    if !seen.contains(&step.next) {
                        seen.push(step.next.clone());
                        frontier.push(step.next);
                    }
                }
            }
        }
        for s in &all {
            assert!(
                seen.contains(s),
                "{s:?} cannot be reached from {:?}",
                M::initial()
            );
        }
    }

    /// No state is a trap: from every state some event leads back to the
    /// initial one, directly or through other states.
    pub fn returns_home<M: Machine>() {
        for s in M::states() {
            let mut seen = alloc::vec![s.clone()];
            let mut frontier = alloc::vec![s.clone()];
            let mut home = s == M::initial();
            while let (false, Some(x)) = (home, frontier.pop()) {
                for e in M::events() {
                    if let Ok(step) = M::step(&x, &e) {
                        home |= step.next == M::initial();
                        if !seen.contains(&step.next) {
                            seen.push(step.next.clone());
                            frontier.push(step.next);
                        }
                    }
                }
            }
            assert!(home, "{s:?} can never return to {:?}", M::initial());
        }
    }

    /// Run `events` from the initial state: the states visited and every
    /// effect asked for, or the first refusal. For scenario tests.
    #[allow(clippy::type_complexity)]
    pub fn run<M: Machine>(
        events: &[M::Event],
    ) -> Result<(M::State, Vec<M::Effect>), Conflict<M::State, M::Event>> {
        let mut state = M::initial();
        let mut effects = Vec::new();
        for e in events {
            let step = M::step(&state, e)?;
            state = step.next;
            effects.extend(step.effects);
        }
        Ok((state, effects))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A light switch with a broken position, to exercise the checks.
    struct Switch;
    #[derive(Clone, Debug, PartialEq)]
    enum S {
        Off,
        On,
    }
    #[derive(Clone, Debug)]
    enum E {
        Flip,
        Off,
    }
    #[derive(Clone, Debug, PartialEq)]
    enum F {
        Lamp(bool),
    }
    impl Machine for Switch {
        type State = S;
        type Event = E;
        type Effect = F;
        fn step(s: &S, e: &E) -> Result<Step<S, F>, Conflict<S, E>> {
            match (s, e) {
                (S::Off, E::Flip) => Ok(Step::with(S::On, [F::Lamp(true)])),
                (S::On, E::Flip | E::Off) => Ok(Step::with(S::Off, [F::Lamp(false)])),
                (S::Off, E::Off) => Err(refuse(s, e, "already off")),
            }
        }
        fn initial() -> S {
            S::Off
        }
        fn states() -> Vec<S> {
            alloc::vec![S::Off, S::On]
        }
        fn events() -> Vec<E> {
            alloc::vec![E::Flip, E::Off]
        }
    }

    #[test]
    fn the_checks_pass_a_sound_machine() {
        check::total::<Switch>();
        check::reachable::<Switch>();
        check::returns_home::<Switch>();
    }

    #[test]
    fn scenarios_collect_effects_and_stop_at_a_refusal() {
        let (s, fx) = check::run::<Switch>(&[E::Flip, E::Off]).unwrap();
        assert_eq!(
            (s, fx),
            (S::Off, alloc::vec![F::Lamp(true), F::Lamp(false)])
        );
        let c = check::run::<Switch>(&[E::Off]).unwrap_err();
        assert_eq!(c.reason, "already off");
        assert!(alloc::format!("{c}").starts_with("already off"));
    }
}
