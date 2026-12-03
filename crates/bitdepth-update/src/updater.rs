//! The updater as the app sees it: a status to show, and actions (check,
//! install, skip, later) that run on a background thread so the window
//! never waits on the network. A staged update is swapped in when the app
//! quits ([`Updater::finish`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::appcast::{Appcast, Release};
use crate::stage::{self, Staged};
use crate::state::State;
use crate::trust::Trust;
use crate::version::Version;
use crate::{fetch, macos, signature, swap};

pub struct Config {
    /// The appcast's URL.
    pub appcast: String,
    /// The running version.
    pub current: Version,
    /// The installed app bundle (`None` when running outside one: checks
    /// still work, installs do not).
    pub installed: Option<PathBuf>,
    /// Where the updater's [`State`] is kept.
    pub state: PathBuf,
    /// Where downloads go while they are checked.
    pub cache: PathBuf,
    /// The check the new app must pass ([`crate::trust::gatekeeper`] when shipped).
    pub trust: Trust,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release),
    /// Staged; it is swapped in when the app quits.
    Ready(Release),
    Failed(String),
}

struct Inner {
    status: Status,
    state: State,
    staged: Option<Staged>,
}

#[derive(Clone)]
pub struct Updater {
    config: Arc<Config>,
    inner: Arc<Mutex<Inner>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Updater {
    pub fn new(config: Config) -> Updater {
        let state = State::load(&config.state);
        Updater {
            config: Arc::new(config),
            inner: Arc::new(Mutex::new(Inner {
                status: Status::Idle,
                state,
                staged: None,
            })),
        }
    }

    pub fn status(&self) -> Status {
        self.inner.lock().unwrap().status.clone()
    }

    pub fn automatic(&self) -> bool {
        self.inner.lock().unwrap().state.automatic
    }

    pub fn set_automatic(&self, on: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        inner.state.automatic = on;
        inner.state.save(&self.config.state)
    }

    /// Check in the background if an automatic check is due.
    pub fn check_if_due(&self) {
        let due = {
            let inner = self.inner.lock().unwrap();
            matches!(inner.status, Status::Idle) && inner.state.due(now())
        };
        if due {
            self.check_now();
        }
    }

    /// Check in the background now (unless a check or download is running
    /// or an update is staged).
    pub fn check_now(&self) {
        {
            let mut inner = self.inner.lock().unwrap();
            if matches!(
                inner.status,
                Status::Checking | Status::Downloading(_) | Status::Ready(_)
            ) {
                return;
            }
            inner.status = Status::Checking;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || me.check())
            .expect("spawn the update check");
    }

    fn check(&self) {
        let floor = self.inner.lock().unwrap().state.floor(&self.config.current);
        let found = newest(&self.config.appcast, &floor);
        let mut inner = self.inner.lock().unwrap();
        inner.state.last_check = Some(now());
        let saved = inner.state.save(&self.config.state);
        inner.status = match (found, saved) {
            (Ok(Some(r)), _) => Status::Available(r),
            (Ok(None), Ok(())) => Status::UpToDate,
            (Err(e), _) | (Ok(None), Err(e)) => Status::Failed(e),
        };
    }

    /// Download and stage the offered release in the background.
    pub fn install(&self) {
        let release = {
            let mut inner = self.inner.lock().unwrap();
            let Status::Available(r) = inner.status.clone() else {
                return;
            };
            if self.config.installed.is_none() {
                inner.status = Status::Failed(
                    "this copy of Bloom is not running from Bloom.app, so it cannot replace itself"
                        .into(),
                );
                return;
            }
            inner.status = Status::Downloading(r.clone());
            r
        };
        let me = self.clone();
        std::thread::Builder::new()
            .name("update-download".into())
            .spawn(move || me.download(release))
            .expect("spawn the update download");
    }

    fn download(&self, release: Release) {
        let installed = self.config.installed.as_deref().expect("install() checked");
        let got = stage::stage(&release, installed, &self.config.cache, self.config.trust);
        let mut inner = self.inner.lock().unwrap();
        match got {
            Ok(s) => {
                inner.staged = Some(s);
                inner.status = Status::Ready(release);
            }
            Err(e) => inner.status = Status::Failed(e),
        }
    }

    /// Never offer the offered release again.
    pub fn skip(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let Status::Available(r) = inner.status.clone() else {
            return Ok(());
        };
        inner.state.skipped = Some(r.version);
        inner.status = Status::Idle;
        inner.state.save(&self.config.state)
    }

    /// Put away what is shown (an offer comes back at the next check; a
    /// staged update still installs on quit).
    pub fn dismiss(&self) {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(
            inner.status,
            Status::Checking | Status::Downloading(_) | Status::Ready(_)
        ) {
            inner.status = Status::Idle;
        }
    }

    /// On quit: swap a staged update in and, if asked, open it. Returns
    /// whether one was installed.
    pub fn finish(&self, relaunch: bool) -> Result<bool, String> {
        let Some(staged) = self.inner.lock().unwrap().staged.take() else {
            return Ok(false);
        };
        let installed = self
            .config
            .installed
            .as_deref()
            .expect("staged only when installed");
        swap::swap(&staged, installed)?;
        if relaunch {
            swap::relaunch(installed)?;
        }
        Ok(true)
    }
}

/// The newest release above `floor` that runs on this Mac.
fn newest(url: &str, floor: &Version) -> Result<Option<Release>, String> {
    let bytes = fetch::bytes(url).map_err(|e| format!("could not check for updates: {e}"))?;
    signature::verify(&bytes)?;
    let macos: Version = macos::version().parse()?;
    Ok(Appcast::parse(&bytes)?.newest(floor, &macos).cloned())
}
