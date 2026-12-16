//! [`Input`]: every WinMM input device, opened and started.
//!
//! Hot-plug: WinMM notifies of device changes only through a window's
//! `WM_DEVICECHANGE`, so the input's thread reads the device list every
//! [`POLL`] and syncs the hub to it. A keyboard plugged in is heard
//! within that time; the read is two cheap calls per device.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::devices::devices;
use super::hub::{Hub, Opener, WinMm};
use crate::clock::host_now;
use crate::port::{Deliver, Port, Wanted};
use crate::registry::Sources;
use crate::source::Source;
use crate::worker;

/// How often the device list is read.
const POLL: Duration = Duration::from_secs(1);

/// Live MIDI input from every wanted device. Dropping it closes them,
/// after which nothing more is delivered.
pub(crate) struct Input {
    /// Dropped to stop the thread: it wakes at once on the disconnect.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Opens every wanted device there is, and follows hot-plug from
    /// then on. WinMM shows no client name.
    pub(crate) fn open(
        _client: &str,
        wanted: Wanted,
        port: Port<Deliver>,
        sources: Arc<Sources>,
    ) -> Result<Input, String> {
        // The callbacks stamp against the clock's epoch: set it here,
        // not on a driver thread.
        host_now();
        let list = move || only(&wanted, devices());
        Input::follow(WinMm::new(port, sources), list, POLL)
    }

    /// Keeps `opener`'s devices open on a thread of this input's: synced
    /// to `list` before this returns, then again every `poll`.
    fn follow<O: Opener + Send + 'static>(
        opener: O,
        mut list: impl FnMut() -> Vec<(u32, Source)> + Send + 'static,
        poll: Duration,
    ) -> Result<Input, String> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (opened, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("stave-midi".into())
            .spawn(move || {
                // The hub lives and dies here: device handles stay on
                // one thread.
                let mut hub = Hub::new(opener);
                hub.sync(&list());
                let _ = opened.send(());
                while stopped.recv_timeout(poll) == Err(RecvTimeoutError::Timeout) {
                    hub.sync(&list());
                }
            })
            .map_err(|e| format!("spawning the MIDI thread: {e}"))?;
        ready
            .recv()
            .map_err(|_| "the MIDI thread exited during setup".to_string())?;
        Ok(Input {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

/// The `listed` devices that `wanted` accepts, at their indices.
fn only(wanted: &Wanted, listed: Vec<(u32, Source)>) -> Vec<(u32, Source)> {
    let mut listed = listed;
    listed.retain(|(_, source)| wanted(source));
    listed
}

impl Drop for Input {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            worker::join(thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{Did, System};
    use super::*;
    use crate::named::named;
    use crate::port::collect;
    use std::time::Instant;

    /// Longer than any test: a poll that never comes round.
    const NEVER: Duration = Duration::from_secs(3600);

    /// An input following `system`'s devices.
    fn follow(system: &System, poll: Duration) -> Input {
        let listed = system.clone();
        Input::follow(system.clone(), move || listed.devices(), poll).expect("start the input")
    }

    /// Waits for `done`, within a time no working input needs.
    fn eventually(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}: not within 20 s");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_systems_input_opens_and_closes() {
        // Real WinMM, with whatever devices the machine has.
        let (port, collected) = collect::port();
        let input =
            Input::open("test", Box::new(|_| true), port, Arc::default()).expect("open input");
        drop(input);
        assert_eq!(collected.lost(), 0);
    }

    #[test]
    fn only_wanted_devices_are_listed_and_keep_their_indices() {
        let system = System::default();
        for (index, name) in ["Keys", "Pad", "Keys"].into_iter().enumerate() {
            system.plug(index, name);
        }
        let wanted: Wanted = Box::new(|source| source.name == "Keys");
        let listed = only(&wanted, system.devices());
        let all = system.devices();
        assert_eq!(listed, [all[0].clone(), all[2].clone()]);
        let nothing: Wanted = Box::new(|_| false);
        assert_eq!(only(&nothing, system.devices()), []);
    }

    #[test]
    fn devices_present_at_the_start_are_open_when_the_input_is() {
        let system = System::default();
        let keys = system.plug(0, "Keys");
        let input = follow(&system, NEVER);
        let id = named(vec![((), "Keys".to_string())])[0].1.id;
        assert_eq!(system.did(), [Did::Opened { device: keys, id }]);
        drop(input);
        assert_eq!(system.did(), [Did::Closed { device: keys }]);
    }

    #[test]
    fn a_device_plugged_in_later_is_opened_at_a_poll() {
        let system = System::default();
        let input = follow(&system, Duration::from_millis(2));
        assert_eq!(system.did(), []);
        let pad = system.plug(0, "Pad");
        let mut did = Vec::new();
        eventually("the plugged device opens", || {
            did.extend(system.did());
            !did.is_empty()
        });
        let id = named(vec![((), "Pad".to_string())])[0].1.id;
        assert_eq!(did, [Did::Opened { device: pad, id }]);
        system.unplug(pad);
        eventually("the unplugged device closes", || {
            did.extend(system.did());
            did.len() > 1
        });
        assert_eq!(did[1], Did::Closed { device: pad });
        drop(input);
        assert_eq!(system.did(), []);
    }

    #[test]
    fn dropping_the_input_stops_its_thread_without_waiting_for_the_poll() {
        let system = System::default();
        let keys = system.plug(0, "Keys");
        let input = follow(&system, NEVER);
        system.did();
        let (dropped, done) = mpsc::channel();
        std::thread::spawn(move || {
            drop(input);
            let _ = dropped.send(());
        });
        // A drop that waited out its poll would take an hour.
        done.recv_timeout(Duration::from_secs(20))
            .expect("the drop is still waiting");
        assert_eq!(system.did(), [Did::Closed { device: keys }]);
    }

    #[test]
    fn a_panic_on_the_input_thread_surfaces_when_the_input_is_dropped() {
        let mut reads = 0;
        let list = move || {
            reads += 1;
            assert!(reads < 2, "the device list could not be read");
            Vec::new()
        };
        let input = Input::follow(System::default(), list, Duration::from_millis(1)).unwrap();
        eventually("the thread panics at its second read", || {
            input.thread.as_ref().is_some_and(|t| t.is_finished())
        });
        let dropping = std::panic::AssertUnwindSafe(|| drop(input));
        let panic = std::panic::catch_unwind(dropping).expect_err("the panic was swallowed");
        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"the device list could not be read")
        );
    }
}
