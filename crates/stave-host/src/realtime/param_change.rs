//! One parameter change, as a [`Processor`](super::Processor) receives it.

/// A parameter set to `value` from frame `frame` of the block on.
///
/// `index` is the param's position in its controller's list
/// ([`Controller::params`](super::Controller::params)), fixed at split
/// time, so the audio half never looks a name up. `value` is the
/// plugin's own normalized position, 0..=1 (VST3's native unit; for
/// CLAP, Audio Units and stages it maps linearly onto `min..=max`, see
/// [`Controller::to_plain`](super::Controller::to_plain)).
///
/// A block's changes are sorted by `frame`; each frame is below the
/// block's length.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ParamChange {
    pub frame: u32,
    pub index: u32,
    pub value: f64,
}

impl ParamChange {
    pub const fn new(frame: u32, index: u32, value: f64) -> Self {
        Self {
            frame,
            index,
            value,
        }
    }
}
