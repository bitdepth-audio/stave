//! What a plugin asked the host to notice since the last poll.

/// Flags the engine polls on the main thread
/// ([`Controller::poll`](super::Controller::poll)), each set by the
/// plugin's own notification (VST3 `restartComponent`, CLAP
/// `latency.changed`/`request_restart`, an AU property listener) and
/// cleared by the poll that reports it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Notices {
    /// Latency changed: re-run delay compensation. The new value is
    /// already in [`Processor::latency`](super::Processor::latency).
    pub latency_changed: bool,
    /// The tail length changed.
    pub tail_changed: bool,
    /// Parameter values moved on the plugin's side (a preset load).
    pub params_changed: bool,
    /// The plugin asked to be deactivated and reactivated (CLAP
    /// `request_restart`).
    pub restart_requested: bool,
}

impl Notices {
    pub fn any(&self) -> bool {
        self.latency_changed || self.tail_changed || self.params_changed || self.restart_requested
    }
}

impl std::ops::BitOr for Notices {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        Self {
            latency_changed: self.latency_changed || o.latency_changed,
            tail_changed: self.tail_changed || o.tail_changed,
            params_changed: self.params_changed || o.params_changed,
            restart_requested: self.restart_requested || o.restart_requested,
        }
    }
}
