//! What the studio has to tell the user: at most one [`Notice`] per
//! [`Domain`], each with a [`Level`]. A domain's next success clears its
//! notice and nothing else, so a device that cannot open is not erased by
//! pressing Play, and a status ("waiting for the device") never hides a
//! failure: the window shows the most severe, then the most recent.

use serde::Serialize;

/// Where a notice comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Device,
    Plugin,
    Project,
    Render,
    Recording,
    Media,
    Engine,
    Transport,
    Edit,
}

/// How much it matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Something in progress ("waiting for the audio device").
    Status,
    /// It worked, but not entirely ("samples were lost").
    Warning,
    /// It failed.
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Notice {
    pub domain: Domain,
    pub level: Level,
    pub text: String,
    /// Order raised (higher is newer).
    pub seq: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Notices {
    list: Vec<Notice>,
    seq: u64,
}

impl Notices {
    /// Raise `text` for `domain`, replacing its earlier notice.
    pub fn raise(&mut self, domain: Domain, level: Level, text: impl Into<String>) {
        self.seq += 1;
        let n = Notice {
            domain,
            level,
            text: text.into(),
            seq: self.seq,
        };
        match self.list.iter_mut().find(|n| n.domain == domain) {
            Some(slot) => *slot = n,
            None => self.list.push(n),
        }
    }

    /// `domain` failed with `text`.
    pub fn fail(&mut self, domain: Domain, text: impl Into<String>) {
        self.raise(domain, Level::Error, text);
    }

    /// `domain` succeeded: its notice goes.
    pub fn clear(&mut self, domain: Domain) {
        self.list.retain(|n| n.domain != domain);
    }

    /// Another project opened: what was about the last one goes; only
    /// the machine's own (the device) stays.
    pub fn new_project(&mut self) {
        self.list.retain(|n| n.domain == Domain::Device);
    }

    /// The notice the window shows: the most severe, then the newest.
    pub fn current(&self) -> Option<&Notice> {
        self.list.iter().max_by_key(|n| (n.level, n.seq))
    }

    /// The notice `error` reports: the most severe problem, then the
    /// newest. A status is not a problem, so it is never this.
    pub fn problem(&self) -> Option<&Notice> {
        self.current().filter(|n| n.level > Level::Status)
    }

    /// The newest status (something in progress), if there is one.
    pub fn status(&self) -> Option<&Notice> {
        self.list
            .iter()
            .filter(|n| n.level == Level::Status)
            .max_by_key(|n| n.seq)
    }

    /// `domain`'s failure, if it has one (for an operation reporting how
    /// it went).
    pub fn error_in(&self, domain: Domain) -> Option<&str> {
        self.list
            .iter()
            .find(|n| n.domain == domain && n.level == Level::Error)
            .map(|n| n.text.as_str())
    }

    /// `domain`'s notice, whatever its level.
    pub fn get(&self, domain: Domain) -> Option<&Notice> {
        self.list.iter().find(|n| n.domain == domain)
    }

    pub fn all(&self) -> &[Notice] {
        &self.list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_success_clears_only_its_own_domain_and_severity_wins() {
        let mut n = Notices::default();
        n.raise(Domain::Device, Level::Error, "no device");
        n.raise(Domain::Device, Level::Status, "waiting");
        n.raise(Domain::Plugin, Level::Error, "plugin failed");
        n.raise(Domain::Recording, Level::Warning, "samples lost");
        // One per domain: the device's error was replaced by its status.
        assert_eq!(n.all().len(), 3);
        assert_eq!(n.current().map(|c| c.text.as_str()), Some("plugin failed"));
        n.clear(Domain::Transport);
        assert_eq!(n.all().len(), 3);
        n.clear(Domain::Plugin);
        assert_eq!(n.current().map(|c| c.text.as_str()), Some("samples lost"));
        assert_eq!(n.error_in(Domain::Device), None);
        n.raise(Domain::Device, Level::Error, "gone");
        assert_eq!(n.error_in(Domain::Device), Some("gone"));
        assert_eq!(n.current().map(|c| c.text.as_str()), Some("gone"));
    }
}
