//! The audio device running the engine: a CoreAudio driver that keeps one
//! engine across device switches, unplugs and rate changes (its workers
//! rejoin each new device's workgroup). Workers park between blocks:
//! the stress test shows it as fast as spinning, and it costs no CPU
//! while idle.
//!
//! With `bitdepth open --no-audio` (a headless engine for agents) there
//! is no device: the engine runs off a silent clock (see `offline.rs`),
//! never touching CoreAudio, so it cannot be heard and cannot fight the
//! window over the interface. Offline renders work as usual.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::offline::Offline;
use crate::prefs::DeviceChoice;
use bitdepth_coreaudio::{
    default_device, devices, DeviceEvent, DeviceInfo, Driver, DriverStatus, StreamConfig,
};
use bitdepth_engine::{AudioEngine, Engine, EngineConfig, EngineHandle, ExecMode, WaitStrategy};

/// `--no-audio`: every device this run opens is the silent offline clock.
static NO_AUDIO: AtomicBool = AtomicBool::new(false);

/// Run without an audio device (`bitdepth open --no-audio`).
pub fn use_no_audio() {
    NO_AUDIO.store(true, Ordering::Relaxed);
}

/// Whether this run has no audio device.
pub fn no_audio() -> bool {
    NO_AUDIO.load(Ordering::Relaxed)
}

/// What the window shows about the running device.
#[derive(Clone, Debug, Default)]
pub struct DeviceStatus {
    pub input: String,
    pub output: String,
    pub sample_rate: f64,
    pub buffer_frames: u32,
    pub input_channels: usize,
    pub output_channels: usize,
    /// The driver's channel names.
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
    /// Reported input + output latency, ms.
    pub latency_ms: (f64, f64),
    /// Why there is no running device, if there is none.
    pub problem: Option<String>,
    /// How the engine threads the graph ("4 threads, hybrid 0.25").
    pub exec: String,
}

pub struct Device {
    backend: Backend,
    pub status: DeviceStatus,
    /// The threading its engine was built with (a change needs a new engine).
    engine: crate::prefs::EngineChoice,
}

/// What runs the engine: a CoreAudio driver, or the silent clock.
enum Backend {
    Hardware(Box<Driver<AudioEngine>>),
    Offline(Offline),
}

fn find(
    list: &[DeviceInfo],
    name: Option<&str>,
    input: bool,
) -> Result<Option<DeviceInfo>, String> {
    let has = |d: &&DeviceInfo| {
        if input {
            d.input_channels > 0
        } else {
            d.output_channels > 0
        }
    };
    if let Some(n) = name {
        if let Some(d) = list.iter().filter(has).find(|d| d.name == n) {
            return Ok(Some(d.clone()));
        }
    }
    match default_device(input) {
        Ok(id) => Ok(list.iter().filter(has).find(|d| d.id == id).cloned()),
        Err(_) if input => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// The stream configuration for `choice` (named devices, or the defaults).
fn config(choice: &DeviceChoice) -> Result<StreamConfig, String> {
    let list = devices().map_err(|e| e.to_string())?;
    let output = find(&list, choice.output.as_deref(), false)?.ok_or("no output device")?;
    let input = find(&list, choice.input.as_deref(), true)?;
    Ok(StreamConfig {
        input: input.map(|d| d.id),
        output: output.id,
        sample_rate: None,
        buffer_frames: choice.buffer_frames,
    })
}

impl Device {
    /// Drive the normal playback engine a block at a time, without opening a hardware stream.
    #[cfg(test)]
    pub fn without_stream() -> Result<(Device, EngineHandle), String> {
        let (handle, engine) = Engine::new(EngineConfig::new(48_000.0, 128));
        let driver = Driver::new(engine).map_err(|e| e.to_string())?;
        let status = DeviceStatus {
            sample_rate: 48_000.0,
            buffer_frames: 128,
            output_channels: 2,
            output_names: vec!["Left".into(), "Right".into()],
            ..Default::default()
        };
        Ok((
            Device {
                backend: Backend::Hardware(Box::new(driver)),
                status,
                engine: Default::default(),
            },
            handle,
        ))
    }

    /// An engine on `choice`'s devices, threaded as `choice.engine` asks.
    pub fn open(choice: &DeviceChoice) -> Result<(Device, EngineHandle), String> {
        let exec = exec_mode(&choice.engine);
        if no_audio() {
            let frames = crate::offline::FRAMES;
            let (handle, engine) = Engine::new(
                EngineConfig::new(
                    crate::offline::RATE,
                    (frames as usize).max(bitdepth_engine::RENDER_BLOCK),
                )
                .with_exec(exec),
            );
            let mut device = Device {
                backend: Backend::Offline(Offline::start(engine)?),
                status: crate::offline::status(),
                engine: choice.engine,
            };
            device.status.exec = exec_label(&exec);
            return Ok((device, handle));
        }
        let cfg = config(choice)?;
        // The driver re-prepares the engine at the device's real rate on open.
        let (handle, engine) =
            Engine::new(EngineConfig::new(48_000.0, cfg.buffer_frames as usize).with_exec(exec));
        let mut driver = Driver::new(engine).map_err(|e| e.to_string())?;
        driver.open(cfg).map_err(|e| e.to_string())?;
        let mut device = Device {
            backend: Backend::Hardware(Box::new(driver)),
            status: DeviceStatus::default(),
            engine: choice.engine,
        };
        device.refresh();
        device.status.exec = exec_label(&exec);
        Ok((device, handle))
    }

    /// Move the running engine to `choice` (the old devices stay if it fails).
    pub fn switch(&mut self, choice: &DeviceChoice) -> Result<(), String> {
        let Backend::Hardware(driver) = &mut self.backend else {
            return Err("this run has no audio device (--no-audio)".into());
        };
        let r = config(choice).and_then(|cfg| driver.switch(cfg).map_err(|e| e.to_string()));
        self.refresh();
        r
    }

    /// Handle unplugs, default-device and rate changes; true if the
    /// running device changed (rate, channels or which device).
    pub fn poll(&mut self) -> bool {
        let Backend::Hardware(driver) = &mut self.backend else {
            return false;
        };
        let events = driver.poll_events();
        if events.is_empty() {
            return false;
        }
        let before = (
            self.status.input.clone(),
            self.status.output.clone(),
            self.status.sample_rate,
            self.status.input_channels,
        );
        self.refresh();
        let lost = events
            .iter()
            .any(|e| matches!(e, DeviceEvent::DeviceLost(_)));
        lost || before
            != (
                self.status.input.clone(),
                self.status.output.clone(),
                self.status.sample_rate,
                self.status.input_channels,
            )
    }

    fn refresh(&mut self) {
        let exec = std::mem::take(&mut self.status.exec);
        self.refresh_status();
        self.status.exec = exec;
    }

    /// The threading its engine was built with.
    pub fn engine(&self) -> crate::prefs::EngineChoice {
        self.engine
    }

    fn refresh_status(&mut self) {
        let Backend::Hardware(driver) = &self.backend else {
            return;
        };
        let names = devices().unwrap_or_default();
        let name = |id| {
            names
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_default()
        };
        let problem = match driver.status() {
            DriverStatus::Running(_) => None,
            DriverStatus::Stopped => Some("no audio device is running".to_string()),
            DriverStatus::Lost { error, .. } => {
                Some(format!("the audio device went away: {error}"))
            }
        };
        self.status = match (driver.stream(), driver.status()) {
            (Some(s), DriverStatus::Running(cfg)) => {
                let (rate, lat) = (s.sample_rate(), s.latency());
                DeviceStatus {
                    input: cfg.input.map(name).unwrap_or_default(),
                    output: name(cfg.output),
                    sample_rate: rate,
                    buffer_frames: s.buffer_frames(),
                    input_channels: s.input_channels(),
                    output_channels: s.output_channels(),
                    input_names: cfg
                        .input
                        .and_then(|i| names.iter().find(|d| d.id == i))
                        .map(|d| d.input_names.clone())
                        .unwrap_or_default(),
                    output_names: names
                        .iter()
                        .find(|d| d.id == cfg.output)
                        .map(|d| d.output_names.clone())
                        .unwrap_or_default(),
                    latency_ms: (
                        lat.input.map_or(0.0, |d| d.millis(rate)),
                        lat.output.millis(rate),
                    ),
                    problem,
                    exec: String::new(),
                }
            }
            _ => DeviceStatus {
                problem,
                ..DeviceStatus::default()
            },
        };
    }

    /// Take the engine out of the stream (which keeps running, silent) to
    /// drive it directly.
    pub fn lend(&mut self) -> Result<Box<AudioEngine>, String> {
        let engine = match &mut self.backend {
            Backend::Hardware(d) => d.lend(),
            Backend::Offline(o) => o.lend(),
        };
        engine.ok_or_else(|| "the engine is already rendering".to_string())
    }

    /// Give the engine back to the stream.
    pub fn restore(&mut self, engine: Box<AudioEngine>) {
        match &mut self.backend {
            Backend::Hardware(d) => d.restore(engine),
            Backend::Offline(o) => o.restore(engine),
        }
    }

    /// CoreAudio overloads on the current stream.
    pub fn overloads(&self) -> u64 {
        match &self.backend {
            Backend::Hardware(d) => d.stream().map_or(0, |s| s.overloads()),
            Backend::Offline(_) => 0,
        }
    }
}

/// The threads a graph runs on: the device callback plus `threads - 1`
/// pool workers (0 = one per performance core, at most 8), waiting as asked.
pub fn exec_mode(choice: &crate::prefs::EngineChoice) -> ExecMode {
    let threads = match choice.threads {
        0 => performance_cores().clamp(1, 8),
        n => n.clamp(1, 16) as usize,
    };
    let wait = match choice.wait {
        crate::prefs::WaitChoice::Park => WaitStrategy::Park,
        crate::prefs::WaitChoice::Hybrid { spin } => WaitStrategy::SpinThenPark {
            spin_fraction: spin.clamp(0.01, 1.0),
        },
        crate::prefs::WaitChoice::Spin => WaitStrategy::Spin,
    };
    if threads > 1 {
        ExecMode::Parallel {
            workers: threads,
            wait,
        }
    } else {
        ExecMode::Serial
    }
}

/// Performance cores (Apple silicon's P-cluster; efficiency cores miss audio
/// deadlines), else every core the OS offers.
fn performance_cores() -> usize {
    #[cfg(target_os = "macos")]
    {
        let mut n: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>();
        let name = c"hw.perflevel0.physicalcpu";
        // SAFETY: a read-only sysctl into a correctly sized int.
        let r = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&raw mut n).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if r == 0 && n > 0 {
            return n as usize;
        }
    }
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// A short label for reports: "4 threads, hybrid 0.25".
pub fn exec_label(mode: &ExecMode) -> String {
    match mode {
        ExecMode::Serial => "1 thread".into(),
        ExecMode::Parallel { workers, wait } => match wait {
            WaitStrategy::SpinThenPark { spin_fraction } => {
                format!("{workers} threads, hybrid {spin_fraction:.2}")
            }
            w => format!("{workers} threads, {}", w.label()),
        },
    }
}
