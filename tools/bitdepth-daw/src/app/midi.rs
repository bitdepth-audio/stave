//! Deliver controller messages (notes, expression and per-note
//! expression) independently of the window's paint cadence, each with
//! its source and timestamp. The same thread keeps the studio's list of
//! connected sources current and applies each source's MPE setting.
use crate::studio::{self, MidiIn, MidiSource, Msg, Shared};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// How often the sources' list and settings are refreshed.
const REFRESH: Duration = Duration::from_millis(500);

pub struct MidiInput {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MidiInput {
    pub fn open(st: Shared, ctx: eframe::egui::Context) -> Option<Self> {
        let (input, mut rx) = bitdepth_midi::Input::open().ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let worker = thread::Builder::new()
            .name("bitdepth-midi-delivery".into())
            .spawn(move || {
                rx.wake_on_input(thread::current());
                let mut msgs = Vec::new();
                let mut applied: HashMap<u32, u8> = HashMap::new();
                let mut refreshed = std::time::Instant::now() - REFRESH;
                while !quit.load(Ordering::Acquire) {
                    rx.drain(|m| {
                        if let Some(msg) = Msg::from_event(m.event) {
                            msgs.push(MidiIn {
                                msg,
                                source: m.source,
                                time: m.time,
                            });
                        }
                    });
                    if !msgs.is_empty() {
                        studio::midi_in(&st, &msgs);
                        msgs.clear();
                        ctx.request_repaint();
                    }
                    if refreshed.elapsed() >= REFRESH {
                        refreshed = std::time::Instant::now();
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
}

/// Report the connected sources to the studio and apply each one's
/// forced MPE zone where it changed.
fn refresh(st: &Shared, input: &bitdepth_midi::Input, applied: &mut HashMap<u32, u8>) {
    let names: HashMap<u32, String> = bitdepth_midi::sources()
        .into_iter()
        .map(|s| (s.id, s.name))
        .collect();
    let sources = input
        .statuses()
        .into_iter()
        .map(|status| MidiSource {
            name: names.get(&status.id).cloned().unwrap_or_default(),
            status,
        })
        .collect();
    studio::set_midi_sources(st, sources);
    for (id, members) in studio::midi_mpe(st) {
        if applied.get(&id) != Some(&members) && input.set_mpe(id, members).is_ok() {
            applied.insert(id, members);
        }
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
