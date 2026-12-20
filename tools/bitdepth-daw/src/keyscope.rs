//! Where the keyboard's commands go: one [`KeyScope`] a frame, derived
//! from what the window shows, and a pure [`route`] deciding what each
//! command does there. A shortcut never reaches a view that is not
//! showing (Delete on the hidden piano roll) and nothing but Quit runs
//! under a modal question ("Save changes?", recovery, reset). The menu
//! bar's picks are explicit choices and are not routed through here.

use crate::keys::Command;

/// What the keyboard addresses this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyScope {
    /// A modal question is up: it alone takes the keys.
    Modal,
    /// The piano roll is the bottom panel's view.
    PianoRoll,
    /// Everything else: the arrangement and the mixer.
    Arrangement,
}

impl KeyScope {
    pub const ALL: [KeyScope; 3] = [KeyScope::Modal, KeyScope::PianoRoll, KeyScope::Arrangement];

    /// The scope for a frame: `modal` (a question is up) wins, then the
    /// piano roll if it is the open view.
    pub fn of(modal: bool, piano_roll: bool) -> KeyScope {
        match (modal, piano_roll) {
            (true, _) => KeyScope::Modal,
            (false, true) => KeyScope::PianoRoll,
            (false, false) => KeyScope::Arrangement,
        }
    }
}

/// What a command pressed in a scope does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Run it as usual.
    Run,
    /// Delete the piano roll's selected notes.
    DeleteNotes,
    /// Delete the arrangement's selection (clips, breakpoints).
    DeleteArrangement,
    /// Not here: the key is swallowed.
    Ignore,
}

/// What `c` does when pressed in `scope`.
pub fn route(c: Command, scope: KeyScope) -> Route {
    match (scope, c) {
        (KeyScope::Modal, Command::Quit) => Route::Run,
        (KeyScope::Modal, _) => Route::Ignore,
        (KeyScope::PianoRoll, Command::DeleteSelection) => Route::DeleteNotes,
        (KeyScope::Arrangement, Command::DeleteSelection) => Route::DeleteArrangement,
        (KeyScope::Arrangement, Command::Quantize) => Route::Ignore,
        (KeyScope::PianoRoll | KeyScope::Arrangement, _) => Route::Run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::ALL;

    /// Every command × scope is routed; under a modal only Quit runs;
    /// deleting always targets the showing view; Quantize only runs on
    /// the piano roll.
    #[test]
    fn every_command_in_every_scope_has_one_route() {
        for &(c, _, _) in ALL {
            for scope in KeyScope::ALL {
                let r = route(c, scope);
                match scope {
                    KeyScope::Modal => assert_eq!(r == Route::Run, c == Command::Quit, "{c:?}"),
                    KeyScope::PianoRoll => assert_ne!(r, Route::DeleteArrangement, "{c:?}"),
                    KeyScope::Arrangement => assert_ne!(r, Route::DeleteNotes, "{c:?}"),
                }
            }
        }
        assert_eq!(
            route(Command::Quantize, KeyScope::Arrangement),
            Route::Ignore
        );
        assert_eq!(route(Command::Quantize, KeyScope::PianoRoll), Route::Run);
        assert_eq!(route(Command::PlayStop, KeyScope::Modal), Route::Ignore);
    }

    #[test]
    fn a_modal_wins_over_the_piano_roll() {
        assert_eq!(KeyScope::of(true, true), KeyScope::Modal);
        assert_eq!(KeyScope::of(false, true), KeyScope::PianoRoll);
        assert_eq!(KeyScope::of(false, false), KeyScope::Arrangement);
    }
}
