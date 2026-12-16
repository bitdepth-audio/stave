//! Deliver controller messages (notes and expression) independently of the window's paint cadence.
use crate::studio::{self, MidiIn, Msg, Shared};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};

#[cfg(not(target_arch = "wasm32"))]
pub struct MidiInput {
    _input: bitdepth_midi::Input,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

#[cfg(target_arch = "wasm32")]
pub struct MidiInput;

impl MidiInput {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(st: Shared, ctx: eframe::egui::Context) -> Option<Self> {
        let (input, mut rx) = bitdepth_midi::Input::open().ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let worker = thread::Builder::new()
            .name("bitdepth-midi-delivery".into())
            .spawn(move || {
                rx.wake_on_input(thread::current());
                let mut msgs = Vec::new();
                while !quit.load(Ordering::Acquire) {
                    let now = bitdepth_midi::host_now();
                    rx.drain(|m| {
                        let age =
                            bitdepth_midi::host_to_nanos(now.saturating_sub(m.time)) as f64 / 1e9;
                        if let Some(msg) = Msg::from_midi(m.kind) {
                            msgs.push(MidiIn { msg, age });
                        }
                    });
                    if !msgs.is_empty() {
                        studio::midi_in(&st, &msgs);
                        msgs.clear();
                        ctx.request_repaint();
                    }
                    thread::park();
                }
            })
            .ok()?;
        Some(Self {
            _input: input,
            stop,
            worker: Some(worker),
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open(_st: Shared, _ctx: eframe::egui::Context) -> Option<Self> {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for MidiInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
