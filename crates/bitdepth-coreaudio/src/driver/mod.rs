//! A driver: one engine handed from stream to stream as devices are
//! switched, lost or change rate.

mod engine;
mod plan;
mod slot;
mod status;

use std::sync::Arc;

pub use engine::DriverEngine;
pub use status::DriverStatus;

use crate::config::StreamConfig;
use crate::device_event::DeviceEvent;
use crate::device_info::DeviceId;
use crate::error::{Error, Result};
use crate::platform::{default_device, device_alive, devices, DeviceWatcher, Stream};
use plan::{adjust, fallback, plan, Action, Running};
use slot::EngineSlot;

/// Owns an engine and at most one running [`Stream`], and moves the
/// engine between streams.
///
/// While a stream runs the engine lives in its IO callback; between
/// streams it is back in the driver. Each open calls
/// [`DriverEngine::attach`] before the engine sees a cycle. Call
/// [`Driver::poll_events`] regularly (a UI timer): it reports device
/// events and recovers from a lost device or a rate change.
///
/// All methods run off the audio thread and may block briefly (opening
/// devices, waiting one cycle for the callback to let go of the engine).
pub struct Driver<E: DriverEngine> {
    slot: Arc<EngineSlot<E>>,
    /// The engine while no stream runs.
    engine: Option<Box<E>>,
    stream: Option<Stream>,
    watcher: DeviceWatcher,
    /// The configuration last asked for with `open`/`switch`, adjusted
    /// to followed rate changes; recovery falls back from it.
    wanted: Option<StreamConfig>,
    status: DriverStatus,
    /// Devices and defaults at the last failed recovery, so a retry
    /// waits for something to actually change.
    tried: Option<Snapshot>,
    /// The engine is lent out ([`Driver::lend`]).
    lent: bool,
}

/// The device ids and the two defaults, sorted.
type Snapshot = (Vec<DeviceId>, Option<DeviceId>, Option<DeviceId>);

fn snapshot() -> Snapshot {
    let mut ids: Vec<DeviceId> = devices().unwrap_or_default().iter().map(|d| d.id).collect();
    ids.sort_unstable_by_key(|d| d.0);
    (ids, default_device(true).ok(), default_device(false).ok())
}

impl<E: DriverEngine> Driver<E> {
    /// A stopped driver holding `engine`, already listening for device
    /// changes.
    pub fn new(engine: E) -> Result<Self> {
        Ok(Self {
            slot: Arc::new(EngineSlot::new()),
            engine: Some(Box::new(engine)),
            stream: None,
            watcher: DeviceWatcher::new()?,
            wanted: None,
            status: DriverStatus::Stopped,
            tried: None,
            lent: false,
        })
    }

    /// Stop any running stream and start one with `config`, or with as
    /// much of it as the devices accept: the output's own rate where it
    /// refuses `config`'s, the nearest buffer size it supports, and no
    /// input where the input cannot run at the output's rate (compare
    /// [`Driver::status`] with [`Driver::wanted`] to see what was given
    /// up). On error the driver is stopped and keeps the engine.
    pub fn open(&mut self, config: StreamConfig) -> Result<()> {
        if self.lent {
            return Err(Error::EngineLent);
        }
        self.wanted = Some(config);
        self.start_adjusted(config)
    }

    /// Stop the stream (if any) and take the engine back. Every device
    /// rate the stream changed is restored.
    pub fn close(&mut self) {
        self.stop();
        self.wanted = None;
        self.status = DriverStatus::Stopped;
    }

    /// Move to `config`. If it cannot be opened, the previous
    /// configuration is reopened and the error returned.
    pub fn switch(&mut self, config: StreamConfig) -> Result<()> {
        if self.lent {
            return Err(Error::EngineLent);
        }
        let previous = match &self.status {
            DriverStatus::Running(c) => Some(*c),
            _ => None,
        };
        let result = self.open(config);
        if let (Err(_), Some(prev)) = (&result, previous) {
            if self.start(prev).is_ok() {
                self.wanted = Some(prev);
            }
        }
        result
    }

    /// Every device event since the last call: the system's (device
    /// list, defaults) and the running stream's (loss, rate). Acts on
    /// them first:
    ///
    /// - a device the stream uses died: reopen with each dead device
    ///   replaced by the current default for its direction (the input
    ///   is dropped if there is no default input), or become
    ///   [`DriverStatus::Lost`] if there is no default output;
    /// - lost, and the devices or defaults changed: try that again;
    /// - the running clock moved to another rate: reopen at that rate.
    ///
    /// Re-selecting a specific device when it is plugged back in is the
    /// app's call (watch for `DevicesChanged` and match
    /// [`DeviceInfo::uid`](crate::DeviceInfo::uid), which on Windows and
    /// Linux is the device's name: one of two identical interfaces
    /// cannot be told from the other there).
    pub fn poll_events(&mut self) -> Vec<DeviceEvent> {
        if self.lent {
            return Vec::new();
        }
        let mut events: Vec<DeviceEvent> = std::iter::from_fn(|| self.watcher.poll()).collect();
        if let Some(s) = &self.stream {
            events.extend(std::iter::from_fn(|| s.poll_event()));
        }
        let running = self.stream.as_ref().map(|s| Running {
            alive: s.is_alive(),
            rate: s.sample_rate(),
        });
        match plan(&self.status, running, &events, device_alive) {
            Action::Nothing => {}
            Action::Recover { lost } => {
                self.stop();
                self.tried = None;
                self.recover(lost);
            }
            Action::Retry => {
                if let DriverStatus::Lost { device, .. } = self.status {
                    if self.tried.as_ref() != Some(&snapshot()) {
                        self.recover(device);
                    }
                }
            }
            Action::FollowRate(rate) => {
                if let Some(w) = self.wanted.as_mut() {
                    w.sample_rate = Some(rate);
                }
                let running = match &self.status {
                    DriverStatus::Running(c) => *c,
                    _ => unreachable!("plan follows a rate only while running"),
                };
                let cfg = StreamConfig {
                    sample_rate: Some(rate),
                    ..running
                };
                if self.start_adjusted(cfg).is_err() {
                    self.recover(running.output);
                }
            }
        }
        events
    }

    /// Take the engine out of the running stream to drive it directly
    /// (an offline render through the same processors). The stream keeps
    /// running and plays silence. Until [`Driver::restore`], device events
    /// wait in their queues and `open` and `switch` refuse. `None` if it
    /// is already lent.
    pub fn lend(&mut self) -> Option<Box<E>> {
        if self.lent {
            return None;
        }
        let engine = if self.stream.is_some() {
            self.slot.take()
        } else {
            self.engine.take()
        }?;
        self.lent = true;
        Some(engine)
    }

    /// Give back the engine [`Driver::lend`] handed out: the stream (if
    /// one runs) plays it from its next cycle.
    pub fn restore(&mut self, engine: Box<E>) {
        assert!(self.lent, "Driver::restore called while engine is not lent");
        self.lent = false;
        match self.stream {
            Some(_) => self.slot.put(engine),
            None => {
                assert!(
                    self.engine.is_none(),
                    "Driver::restore called with engine already present"
                );
                self.engine = Some(engine);
            }
        }
    }

    /// What the driver is doing.
    pub fn status(&self) -> &DriverStatus {
        &self.status
    }

    /// The configuration last asked for with `open` or `switch` (its
    /// rate following the clock's since), which the running one may
    /// differ from: see [`Driver::open`]. `None` once closed.
    pub fn wanted(&self) -> Option<&StreamConfig> {
        self.wanted.as_ref()
    }

    /// The running stream (for its latency, overloads and channels).
    pub fn stream(&self) -> Option<&Stream> {
        self.stream.as_ref()
    }

    /// Open `config` and hand it the engine.
    fn start(&mut self, config: StreamConfig) -> Result<()> {
        self.stop();
        let mut engine = self.engine.take().expect("the engine is home once stopped");
        let slot = self.slot.clone();
        let stream = match Stream::open(config, move |io| slot.with(|e| e.render(io))) {
            Ok(s) => s,
            Err(e) => {
                self.engine = Some(engine);
                self.status = DriverStatus::Stopped;
                return Err(e);
            }
        };
        engine.attach(&stream);
        self.slot.put(engine);
        self.status = DriverStatus::Running(StreamConfig {
            sample_rate: Some(stream.sample_rate()),
            ..config
        });
        self.stream = Some(stream);
        Ok(())
    }

    /// `start`, retrying with what `adjust` gives up each time the
    /// devices refuse.
    fn start_adjusted(&mut self, mut config: StreamConfig) -> Result<()> {
        loop {
            match self.start(config) {
                Ok(()) => return Ok(()),
                Err(e) => match adjust(&config, &e) {
                    Some(next) => config = next,
                    None => return Err(e),
                },
            }
        }
    }

    /// Reopen on fallback devices after `lost` went away, or become Lost.
    fn recover(&mut self, lost: DeviceId) {
        let Some(wanted) = self.wanted else {
            self.status = DriverStatus::Stopped;
            return;
        };
        let result = fallback(&wanted, device_alive, default_device)
            .and_then(|cfg| self.start_adjusted(cfg));
        if let Err(error) = result {
            self.tried = Some(snapshot());
            self.status = DriverStatus::Lost {
                device: lost,
                error,
            };
        }
    }

    /// Take the engine back from the callback, then drop the stream.
    fn stop(&mut self) {
        // `_stream` (not `_`) holds the stream to the end of the block.
        if let Some(_stream) = self.stream.take() {
            self.engine = self.slot.take();
        }
    }
}

impl<E: DriverEngine> Drop for Driver<E> {
    fn drop(&mut self) {
        self.stop();
    }
}
