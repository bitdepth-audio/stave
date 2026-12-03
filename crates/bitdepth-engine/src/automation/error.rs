//! Why a point list was refused by `LaneWriter::publish`.

use std::fmt;

/// A point list `LaneWriter::publish` refused; the lane keeps its old list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PublishError {
    /// More points than the lane was created for.
    TooManyPoints { len: usize, capacity: usize },
    /// `points[index].beat` is not finite or is before the previous point.
    Unsorted { index: usize },
    /// `points[index]` has a value outside `0..=1` or a curve outside `-1..=1`.
    OutOfRange { index: usize },
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::TooManyPoints { len, capacity } => {
                write!(f, "{len} automation points do not fit a lane of {capacity}")
            }
            Self::Unsorted { index } => write!(
                f,
                "automation point {index} is not at a finite beat after the previous point"
            ),
            Self::OutOfRange { index } => {
                write!(
                    f,
                    "automation point {index} has a value outside 0..=1 or a curve outside -1..=1"
                )
            }
        }
    }
}

impl std::error::Error for PublishError {}
