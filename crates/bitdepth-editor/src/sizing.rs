//! How an editor meets the space an app gives it, as a small state
//! machine (a pure [`Sizing::want`] / [`Sizing::settle`] pair, the side
//! effect — asking the plugin to resize — performed by the caller):
//!
//! ```text
//! Untried ──want(a)──▶ ask Resize(a) ──took(s)──▶ Resizable { asked: a, took: s }
//!    │                               └─refused──▶ Fixed
//! Resizable ──want(b ≠ asked)──▶ ask Resize(b) ──took/refused──▶ Resizable (keeps last good)
//! Fixed ──want──▶ nothing (the app scales the view instead)
//! ```
//!
//! A resizable editor (Melodyne, most big editors) is resized to the
//! space, so it draws crisp and whole; a fixed one is scaled by its
//! container. Scaling a resizable editor is wrong on macOS: many draw
//! with their own GPU layer and ignore the container's bounds scaling,
//! so only a corner of them shows.

/// A size in whole host units (points on macOS), as plugins take it.
pub type Whole = (i32, i32);

/// Round a size to what a plugin is asked for.
pub fn whole((w, h): (f64, f64)) -> Whole {
    (w.round().max(1.0) as i32, h.round().max(1.0) as i32)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Sizing {
    /// Not asked yet whether the editor resizes.
    #[default]
    Untried,
    /// It does not: the app scales it to the space.
    Fixed,
    /// It does: last asked `asked`, and it took `took` (its limits may
    /// differ from what was asked).
    Resizable { asked: Whole, took: (f64, f64) },
}

/// The side effect a step asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// Ask the plugin to resize to this size.
    Resize(Whole),
}

/// What became of a [`Effect::Resize`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Took((f64, f64)),
    Refused,
}

impl Sizing {
    /// The space offered is `space`: what to ask the plugin, if anything.
    pub fn want(self, space: (f64, f64)) -> Option<Effect> {
        let a = whole(space);
        match self {
            Sizing::Fixed => None,
            Sizing::Resizable { asked, .. } if asked == a => None,
            Sizing::Untried | Sizing::Resizable { .. } => Some(Effect::Resize(a)),
        }
    }

    /// The plugin answered a resize to `asked` with `outcome`.
    pub fn settle(self, asked: Whole, outcome: Outcome) -> Sizing {
        match (self, outcome) {
            (_, Outcome::Took(took)) => Sizing::Resizable { asked, took },
            (Sizing::Untried | Sizing::Fixed, Outcome::Refused) => Sizing::Fixed,
            // A resizable editor that refuses one size keeps its last
            // good one, and is not asked for this size again.
            (Sizing::Resizable { took, .. }, Outcome::Refused) => Sizing::Resizable { asked, took },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states() -> Vec<Sizing> {
        vec![
            Sizing::Untried,
            Sizing::Fixed,
            Sizing::Resizable {
                asked: (800, 300),
                took: (800.0, 320.0),
            },
        ]
    }
    fn spaces() -> Vec<(f64, f64)> {
        vec![
            (800.0, 300.0),
            (800.4, 299.6),
            (1200.0, 700.0),
            (1.0, 1.0),
            (0.0, 0.0),
        ]
    }
    fn outcomes() -> Vec<Outcome> {
        vec![Outcome::Took((640.0, 480.0)), Outcome::Refused]
    }

    /// Every state × space × outcome is defined, and the machine settles:
    /// asking again for the space just settled asks nothing more.
    #[test]
    fn every_step_is_total_and_settles() {
        for s in states() {
            for space in spaces() {
                match s.want(space) {
                    None => assert!(!matches!(s, Sizing::Untried), "{s:?} must ask once"),
                    Some(Effect::Resize(a)) => {
                        assert_eq!(a, whole(space));
                        for o in outcomes() {
                            let next = s.settle(a, o);
                            assert_eq!(
                                next.want(space),
                                None,
                                "{s:?} → {next:?} asks again for {space:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_fixed_editor_is_never_asked() {
        for space in spaces() {
            assert_eq!(Sizing::Fixed.want(space), None);
        }
    }

    #[test]
    fn a_refusal_after_success_keeps_the_last_good_size() {
        let s = Sizing::Untried.settle((800, 300), Outcome::Took((800.0, 320.0)));
        let s = s.settle((10, 10), Outcome::Refused);
        assert_eq!(
            s,
            Sizing::Resizable {
                asked: (10, 10),
                took: (800.0, 320.0)
            }
        );
    }

    #[test]
    fn sizes_are_asked_in_whole_units_never_zero() {
        assert_eq!(whole((0.2, -3.0)), (1, 1));
        assert_eq!(whole((799.5, 300.49)), (800, 300));
    }
}
