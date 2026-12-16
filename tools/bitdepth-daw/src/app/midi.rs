//! Deliver controller messages (notes, expression and per-note
//! expression) independently of the window's paint cadence, each with
//! its source and its time on the audio device's clock. The same thread
//! keeps the studio's list of connected sources current and applies
//! each source's MPE setting.
use crate::studio::Shared;
#[cfg(not(target_arch = "wasm32"))]
use crate::studio::{self, MidiIn, Msg};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// How often the sources' list and settings are refreshed.
#[cfg(not(target_arch = "wasm32"))]
const REFRESH: Duration = Duration::from_millis(500);

#[cfg(not(target_arch = "wasm32"))]
pub struct MidiInput {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

#[cfg(target_arch = "wasm32")]
pub struct MidiInput;

impl MidiInput {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(st: Shared, ctx: eframe::egui::Context) -> Option<Self> {
        let (input, mut rx) = bitdepth_midi::Input::open().ok()?;
        // Message times onto the device's clock, where the engine
        // publishes each cycle's song frame.
        let map = bitdepth_midi::ClockMap::measure(bitdepth_coreaudio::host_time_now);
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let worker = thread::Builder::new()
            .name("bitdepth-midi-delivery".into())
            .spawn(move || {
                rx.wake_on_input(thread::current());
                let mut msgs = Vec::new();
                let mut applied: HashMap<u32, u8> = HashMap::new();
                let mut refreshed: Option<Instant> = None;
                while !quit.load(Ordering::Acquire) {
                    rx.drain(|m| {
                        if let Some(msg) = Msg::from_event(m.event) {
                            msgs.push(MidiIn {
                                msg,
                                source: m.source,
                                time: map.nanos(m.time),
                            });
                        }
                    });
                    if !msgs.is_empty() {
                        studio::midi_in(&st, &msgs);
                        msgs.clear();
                        ctx.request_repaint();
                    }
                    if refreshed.is_none_or(|at| at.elapsed() >= REFRESH) {
                        refreshed = Some(Instant::now());
                        refresh(&st, &input, &mut applied);
                    }
                    thread::park_timeout(REFRESH);
                }
            })
            .ok()?;
        Some(Self {
            stop,
            worker: Some(worker),
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open(_st: Shared, _ctx: eframe::egui::Context) -> Option<Self> {
        None
    }
}

/// Report the connected sources to the studio and apply each one's
/// forced MPE zone where it changed.
#[cfg(not(target_arch = "wasm32"))]
fn refresh(st: &Shared, input: &bitdepth_midi::Input, applied: &mut HashMap<u32, u8>) {
    let names: HashMap<u32, String> = bitdepth_midi::sources()
        .into_iter()
        .map(|s| (s.id, s.name))
        .collect();
    let sources = input
        .statuses()
        .into_iter()
        .map(|s| studio::MidiSource {
            id: s.id,
            name: names.get(&s.id).cloned().unwrap_or_default(),
            lower_zone: s.lower_zone,
            upper_zone: s.upper_zone,
            forced: s.forced,
            unsupported: s.unsupported,
        })
        .collect();
    studio::set_midi_sources(st, sources);
    for (id, members) in studio::midi_mpe(st) {
        if applied.get(&id) != Some(&members) {
            input.set_mpe(id, members);
            applied.insert(id, members);
        }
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
