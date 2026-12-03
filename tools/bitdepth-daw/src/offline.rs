//! The silent clock a `--no-audio` run plays on: a thread that runs the
//! engine block after block in real time and throws the output away, so
//! the transport moves, graph changes land and meters read as they would
//! on a device, but nothing reaches CoreAudio. Renders borrow the engine
//! from it exactly as from a device (`lend`/`restore`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bitdepth_engine::AudioEngine;

use crate::device::DeviceStatus;

/// The offline clock's rate, Hz.
pub const RATE: f64 = 48_000.0;
/// Its block, frames (plugins open at this maximum).
pub const FRAMES: u32 = 512;

/// What the window and the API report as the device.
pub fn status() -> DeviceStatus {
    DeviceStatus {
        output: "No audio device (offline)".into(),
        sample_rate: RATE,
        buffer_frames: FRAMES,
        output_channels: 2,
        output_names: vec!["Offline L".into(), "Offline R".into()],
        ..DeviceStatus::default()
    }
}

/// The running clock. Dropping it stops the thread.
pub struct Offline {
    /// The engine while it is home (not lent to a render).
    engine: Arc<Mutex<Option<Box<AudioEngine>>>>,
    stop: Arc<AtomicBool>,
}

impl Offline {
    pub fn start(engine: AudioEngine) -> Result<Offline, String> {
        let slot = Arc::new(Mutex::new(Some(Box::new(engine))));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, halt) = (slot.clone(), stop.clone());
        std::thread::Builder::new()
            .name("bitdepth-offline-clock".into())
            .spawn(move || {
                let period = Duration::from_secs_f64(f64::from(FRAMES) / RATE);
                let mut next = Instant::now();
                while !halt.load(Ordering::Relaxed) {
                    if let Some(e) = s
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_mut()
                    {
                        e.process(&[], &mut [], FRAMES as usize);
                    }
                    next += period;
                    let now = Instant::now();
                    match next.checked_duration_since(now) {
                        Some(wait) => std::thread::sleep(wait),
                        // Fell behind (a slow plugin, a suspended laptop): carry on from now.
                        None => next = now,
                    }
                }
            })
            .map_err(|e| format!("could not start the offline clock: {e}"))?;
        Ok(Offline { engine: slot, stop })
    }

    /// Take the engine for a render; `None` if it is already out.
    pub fn lend(&mut self) -> Option<Box<AudioEngine>> {
        self.engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub fn restore(&mut self, engine: Box<AudioEngine>) {
        *self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(engine);
    }
}

impl Drop for Offline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
