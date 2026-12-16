//! The update flow end to end: an appcast and DMG served from localhost,
//! an installed dummy app in a temp folder, and the updater checking,
//! staging and swapping it. macOS only: it runs hdiutil, codesign and
//! the rest of the tools macOS ships.
#![cfg(target_os = "macos")]

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bitdepth_update::{bundle, stage, trust, Config, Status, Updater, Version};
use support::Server;

const ID: &str = "audio.bitdepth.bloom";

struct Rig {
    dir: PathBuf,
    installed: PathBuf,
    server: Server,
}

impl Rig {
    /// Bitdepth 0.1.0 installed in `<scratch>/Applications`.
    fn new(name: &str) -> Rig {
        let dir = support::scratch(name);
        let apps = dir.join("Applications");
        std::fs::create_dir_all(&apps).unwrap();
        let installed = support::app(&apps, ID, "0.1.0");
        Rig {
            dir,
            installed,
            server: Server::start(),
        }
    }

    /// Publish a DMG of an app with this id and version, listed in the
    /// appcast as `listed`; `tamper` changes the served bytes after the
    /// digest is taken.
    fn publish(&self, id: &str, version: &str, listed: &str, tamper: bool) {
        let build = self.dir.join(format!("build-{version}"));
        std::fs::create_dir_all(&build).unwrap();
        let app = support::app(&build, id, version);
        let mut bytes = support::dmg(&app, &self.dir.join(format!("{version}.dmg")));
        let sha = support::sha256(&bytes, &self.dir);
        if tamper {
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0xff;
        }
        let len = bytes.len();
        self.server.put("Bitdepth.dmg", bytes);
        let cast = format!(
            r#"{{"releases":[{{"version":"{listed}","url":"{}","sha256":"{sha}","size":{len},"minimum_macos":"11.0","notes":"Faster."}}]}}"#,
            self.server.url("Bitdepth.dmg")
        );
        self.server.put("appcast.json", cast.into_bytes());
    }

    fn updater(&self, trust: trust::Trust) -> Updater {
        Updater::new(Config {
            trust,
            ..self.config()
        })
    }

    fn config(&self) -> Config {
        Config {
            appcast: self.server.url("appcast.json"),
            current: "0.1.0".parse().unwrap(),
            installed: Some(self.installed.clone()),
            state: self.dir.join("support/update.json"),
            cache: self.dir.join("cache"),
            trust: trust::codesign,
        }
    }
}

/// Wait for the updater to leave a busy status.
fn settle(u: &Updater) -> Status {
    let t = Instant::now();
    loop {
        let s = u.status();
        if !matches!(s, Status::Checking | Status::Downloading(_)) {
            return s;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "still {s:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn version(app: &Path) -> Version {
    bundle::version(app).unwrap()
}

#[test]
fn a_newer_release_is_offered_downloaded_checked_and_swapped_in_on_quit() {
    let rig = Rig::new("happy");
    rig.publish(ID, "0.2.0", "0.2.0", false);
    let u = rig.updater(trust::codesign);
    u.check_now();
    let Status::Available(r) = settle(&u) else {
        panic!("{:?}", u.status())
    };
    assert_eq!(
        (r.version.to_string(), r.notes.as_str()),
        ("0.2.0".into(), "Faster.")
    );
    u.install();
    assert!(matches!(settle(&u), Status::Ready(_)), "{:?}", u.status());
    assert_eq!(
        version(&rig.installed),
        "0.1.0".parse().unwrap(),
        "nothing changes until quit"
    );
    assert!(stage::staging_dir(&rig.installed)
        .join("Bloom.app")
        .exists());
    assert!(u.finish(false).unwrap());
    assert_eq!(version(&rig.installed), "0.2.0".parse().unwrap());
    assert!(
        trust::codesign(&rig.installed).is_ok(),
        "the swapped-in app is whole"
    );
    assert!(
        !stage::staging_dir(&rig.installed).exists(),
        "the old app is gone"
    );
    assert!(!u.finish(false).unwrap(), "nothing left to install");
    assert!(
        std::fs::read_dir(rig.dir.join("cache"))
            .unwrap()
            .next()
            .is_none(),
        "the DMG is cleaned up"
    );
}

/// Install the published release and expect it refused with `why`,
/// leaving the installed app as it was and nothing staged.
fn refused(rig: &Rig, trust: trust::Trust, why: &str) {
    let u = rig.updater(trust);
    u.check_now();
    assert!(
        matches!(settle(&u), Status::Available(_)),
        "{:?}",
        u.status()
    );
    u.install();
    match settle(&u) {
        Status::Failed(e) => assert!(e.contains(why), "{e}"),
        s => panic!("expected a refusal ({why}), got {s:?}"),
    }
    assert!(!u.finish(false).unwrap());
    assert_eq!(version(&rig.installed), "0.1.0".parse().unwrap());
    assert!(!stage::staging_dir(&rig.installed).exists());
}

#[test]
fn a_download_that_does_not_match_the_appcast_is_refused() {
    let rig = Rig::new("tampered");
    rig.publish(ID, "0.2.0", "0.2.0", true);
    refused(&rig, trust::codesign, "SHA-256");
}

// A test per refusal: each rig's DMG is built and mounted by hdiutil,
// seconds apiece, so the two run in parallel.
#[test]
fn another_app_than_promised_is_refused() {
    let rig = Rig::new("wrong-id");
    rig.publish("com.example.other", "0.2.0", "0.2.0", false);
    refused(&rig, trust::codesign, "not audio.bitdepth.bloom");
}

#[test]
fn another_version_than_promised_is_refused() {
    let rig = Rig::new("wrong-version");
    rig.publish(ID, "0.3.0", "0.2.0", false);
    refused(&rig, trust::codesign, "version 0.3.0");
}

#[test]
fn gatekeeper_refuses_an_app_without_a_developer_id() {
    let rig = Rig::new("gatekeeper");
    rig.publish(ID, "0.2.0", "0.2.0", false);
    refused(&rig, trust::gatekeeper, "Gatekeeper");
}

#[test]
fn an_app_changed_after_signing_is_refused() {
    let dir = support::scratch("broken-signature");
    let app = support::app(&dir, ID, "0.2.0");
    assert!(trust::codesign(&app).is_ok());
    std::fs::write(
        app.join("Contents/MacOS/Bloom"),
        "#!/bin/sh\necho changed\n",
    )
    .unwrap();
    assert!(trust::codesign(&app).unwrap_err().contains("signature"));
}

#[test]
fn a_skipped_release_is_not_offered_again_and_checks_wait_a_day() {
    let rig = Rig::new("skip");
    rig.publish(ID, "0.2.0", "0.2.0", false);
    let u = rig.updater(trust::codesign);
    u.check_if_due();
    assert!(
        matches!(settle(&u), Status::Available(_)),
        "the first check is due"
    );
    u.skip().unwrap();
    assert_eq!(u.status(), Status::Idle);
    u.check_if_due();
    assert_eq!(u.status(), Status::Idle, "checked less than a day ago");
    u.check_now();
    assert_eq!(settle(&u), Status::UpToDate, "0.2.0 was skipped");
    // A new run remembers both.
    let again = rig.updater(trust::codesign);
    again.check_if_due();
    assert_eq!(again.status(), Status::Idle);
    again.set_automatic(false).unwrap();
    assert!(!rig.updater(trust::codesign).automatic());
}

#[test]
fn a_missing_appcast_or_a_copy_outside_an_app_fails_plainly() {
    let rig = Rig::new("failures");
    let u = rig.updater(trust::codesign);
    u.check_now();
    match settle(&u) {
        Status::Failed(e) => assert!(e.contains("could not check for updates"), "{e}"),
        s => panic!("{s:?}"),
    }
    rig.publish(ID, "0.2.0", "0.2.0", false);
    let loose = Updater::new(Config {
        installed: None,
        ..rig.config()
    });
    loose.check_now();
    assert!(matches!(settle(&loose), Status::Available(_)));
    loose.install();
    assert!(
        matches!(loose.status(), Status::Failed(e) if e.contains("not running from Bloom.app"))
    );
}
