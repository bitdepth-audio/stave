//! One modal at a time. Questions that block the window (recovery, a
//! project dialog, Reset Settings) and offers that wait for an answer (a
//! crash report, an update) used to open at once, stacked on the same
//! anchor. [`turn`] picks the one to show, in [`Modal`]'s order; the rest
//! wait for it to be answered. The keyboard is the modal's while one is up
//! (see keyscope.rs).

/// The modals, most urgent first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modal {
    /// Unsaved work from a crashed run: keep it or not.
    Recovery,
    /// New, Open, Save changes?, Save as Template…
    ProjectDialog,
    /// Reset Settings?
    Reset,
    /// Bloom quit unexpectedly: send a report?
    CrashOffer,
    /// An update to download or install.
    Update,
}

impl Modal {
    pub const ALL: [Modal; 5] = [
        Modal::Recovery,
        Modal::ProjectDialog,
        Modal::Reset,
        Modal::CrashOffer,
        Modal::Update,
    ];

    /// Whether it takes the keyboard (questions do; offers wait politely).
    pub fn takes_keys(self) -> bool {
        match self {
            Modal::Recovery | Modal::ProjectDialog | Modal::Reset => true,
            Modal::CrashOffer | Modal::Update => false,
        }
    }
}

/// The modal to show, given which are pending (`pending(m)`): the first
/// pending one in [`Modal::ALL`]'s order.
pub fn turn(pending: impl Fn(Modal) -> bool) -> Option<Modal> {
    Modal::ALL.into_iter().find(|&m| pending(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over every set of pending modals, exactly the most urgent shows.
    #[test]
    fn only_the_most_urgent_pending_modal_shows() {
        for bits in 0u32..(1 << Modal::ALL.len()) {
            let pending =
                |m: Modal| bits & (1 << Modal::ALL.iter().position(|&x| x == m).unwrap()) != 0;
            let shown = turn(pending);
            match shown {
                None => assert_eq!(bits, 0),
                Some(m) => {
                    assert!(pending(m));
                    let rank = Modal::ALL.iter().position(|&x| x == m).unwrap();
                    assert_eq!(
                        bits & ((1 << rank) - 1),
                        0,
                        "a more urgent modal was pending"
                    );
                }
            }
        }
    }
}
