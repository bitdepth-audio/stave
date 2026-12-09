//! What the session is doing: one thing at a time, and every change of it
//! passes through idle.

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
}
