//! The compile environment the two halves share, so a reconfigure on the
//! device side reaches every later compile on the UI side.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use crate::{CompileEnv, NodeId};

/// What the next compile must use. Locked only off the audio thread: for
/// the length of one `submit`, and for the length of one `reconfigure`,
/// so a schedule is never compiled against an environment that changes
/// before it is adopted.
pub(crate) struct SharedEnv(Mutex<EnvState>);

pub(crate) struct EnvState {
    pub current: CompileEnv,
    /// Kept nodes whose processor reported a new latency after a
    /// reconfigure, not yet folded into the handle's layout.
    pub latency: HashMap<NodeId, u32>,
}

impl SharedEnv {
    pub(crate) fn new(initial: CompileEnv) -> Self {
        Self(Mutex::new(EnvState {
            current: initial,
            latency: HashMap::new(),
        }))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, EnvState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
