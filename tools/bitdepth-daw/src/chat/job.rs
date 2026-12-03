//! One message's reply, worked out on its own thread: the provider runs
//! there (a `claude` or `curl` process, tool calls to Bloom's API) and
//! sends events back over a channel the window drains each frame. Stop
//! kills whatever process is running and tells the worker to give up.

use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use eframe::egui;

use super::transcript::{Event, Thread};

/// What a provider is asked.
#[derive(Clone, Debug)]
pub struct Request {
    pub text: String,
    pub thread: Thread,
    /// The open project's folder.
    pub cwd: PathBuf,
    /// Bloom's local API, `http://127.0.0.1:7350`.
    pub api: String,
}

/// The worker's side: events to the window (each wakes it to repaint).
pub struct Out {
    tx: Sender<Event>,
    ctx: Option<egui::Context>,
}

impl Out {
    pub fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }
}

/// Stop a reply: a flag the worker checks between steps, and the process
/// it is waiting on, to kill.
#[derive(Clone, Default)]
pub struct Stop {
    flag: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Stop {
    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Some(c) = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            let _ = c.kill();
        }
    }

    /// Keep the running process where Stop can kill it (its pipes already
    /// taken by the caller). Stopped already: it is killed at once.
    pub fn hold(&self, mut c: Child) {
        // Checked under the lock, so a Stop racing this either sees the
        // process or has set the flag first.
        let mut slot = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped() {
            let _ = c.kill();
        }
        *slot = Some(c);
    }

    /// The held process, waited for once its output has ended.
    pub fn release(&self) -> Option<ExitStatus> {
        let c = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        c.and_then(|mut c| c.wait().ok())
    }
}

/// A reply in progress.
pub struct Job {
    events: Receiver<Event>,
    pub stop: Stop,
}

impl Job {
    /// Run `work` on its own thread.
    pub fn spawn(
        ctx: Option<egui::Context>,
        work: impl FnOnce(&Out, &Stop) + Send + 'static,
    ) -> Job {
        let (tx, events) = mpsc::channel();
        let stop = Stop::default();
        let s = stop.clone();
        std::thread::Builder::new()
            .name("bloom-chat".into())
            .spawn(move || {
                let out = Out { tx, ctx };
                work(&out, &s);
                // The sender drops here: the window sees the reply end.
                if let Some(c) = &out.ctx {
                    c.request_repaint();
                }
            })
            .expect("spawn the chat worker");
        Job { events, stop }
    }

    /// The events that arrived since the last frame, and whether the
    /// worker has finished.
    pub fn drain(&self) -> (Vec<Event>, bool) {
        let mut got = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(e) => got.push(e),
                Err(TryRecvError::Empty) => return (got, false),
                Err(TryRecvError::Disconnected) => return (got, true),
            }
        }
    }
}

// Unix: the test runs /bin/sleep.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_job_streams_then_ends_and_stop_kills_its_process() {
        let job = Job::spawn(None, |out, stop| {
            out.send(Event::Text("a".into()));
            let child = std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .expect("sleep");
            stop.hold(child);
            out.send(Event::Text("b".into()));
            while !stop.stopped() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let status = stop.release().expect("waited");
            assert!(!status.success(), "killed");
        });
        let mut texts = Vec::new();
        let t0 = std::time::Instant::now();
        loop {
            let (got, done) = job.drain();
            texts.extend(got);
            if texts.len() == 2 {
                job.stop.stop();
            }
            if done {
                break;
            }
            assert!(t0.elapsed().as_secs() < 10, "the job ends once stopped");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            texts,
            vec![Event::Text("a".into()), Event::Text("b".into())]
        );
    }
}
