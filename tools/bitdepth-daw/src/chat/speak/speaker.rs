//! The speaker: one ordinary thread (started the first time there is
//! something to say) that says queued sentences in turn, each through a
//! voice running in its own process. Nothing here touches the audio
//! engine or blocks the window. A hush (a new message, Stop, Bitdepth
//! Voice's key) cuts off the sentence being said and drops the rest.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::activity::Activity;
use super::prefs::Prefs;

/// Something that can say a sentence out loud.
pub trait Voice: Send + 'static {
    /// Say `text`, returning as soon as `hushed()` turns true. `Err` when
    /// it could not be said as asked (shown in the chat once).
    fn say(&self, text: &str, prefs: &Prefs, hushed: &dyn Fn() -> bool) -> Result<(), String>;
}

struct Line {
    text: String,
    prefs: Prefs,
    /// The hush count when it was queued: a later hush drops it.
    hushes: u64,
}

pub struct Speaker {
    activity: Arc<Activity>,
    tx: Option<Sender<Line>>,
    voice: Option<Box<dyn Voice>>,
    /// The latest reason a sentence could not be said as asked.
    problem: Arc<Mutex<Option<String>>>,
}

impl Speaker {
    pub fn new(activity: Arc<Activity>, voice: Box<dyn Voice>) -> Speaker {
        Speaker {
            activity,
            tx: None,
            voice: Some(voice),
            problem: Default::default(),
        }
    }

    pub fn activity(&self) -> &Arc<Activity> {
        &self.activity
    }

    /// Queue `text` to be said, unless speech was hushed since `hushes`
    /// (the count when the reply it belongs to began).
    pub fn say(&mut self, text: String, prefs: &Prefs, hushes: u64) {
        let line = Line {
            text,
            prefs: prefs.clone(),
            hushes,
        };
        if self.tx.is_none() {
            let Some(voice) = self.voice.take() else {
                return;
            };
            let (tx, rx) = mpsc::channel();
            let (activity, problem) = (self.activity.clone(), self.problem.clone());
            let spawned = std::thread::Builder::new()
                .name("bloom-speech".into())
                .spawn(move || work(rx, voice, &activity, &problem));
            if let Err(e) = spawned {
                self.set_problem(format!("could not start speaking: {e}"));
                return;
            }
            self.tx = Some(tx);
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(line);
        }
    }

    /// Stop speaking now and drop what is queued.
    pub fn hush(&self) {
        self.activity.hush();
    }

    /// Why a sentence could not be said as asked, once.
    pub fn take_problem(&self) -> Option<String> {
        self.problem
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn set_problem(&self, e: String) {
        *self
            .problem
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
    }
}

/// The speaker's thread: each line in turn, until the window goes.
fn work(
    rx: Receiver<Line>,
    voice: Box<dyn Voice>,
    activity: &Activity,
    problem: &Mutex<Option<String>>,
) {
    let mut next = rx.recv().ok();
    while let Some(line) = next.take() {
        if line.hushes == activity.hushes() {
            activity.started();
            let hushed = || activity.hushes() != line.hushes;
            if let Err(e) = voice.say(&line.text, &line.prefs, &hushed) {
                *problem
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
            }
        }
        // Speaking runs on through queued sentences; quiet only when none is.
        next = rx.try_recv().ok();
        if next.is_none() {
            activity.stopped();
            next = rx.recv().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Says by noting the text down, taking `ms` (cut short by a hush).
    struct Notes {
        said: Arc<Mutex<Vec<String>>>,
        ms: u64,
    }

    impl Voice for Notes {
        fn say(&self, text: &str, _: &Prefs, hushed: &dyn Fn() -> bool) -> Result<(), String> {
            for _ in 0..self.ms / 5 {
                if hushed() {
                    self.said.lock().unwrap().push(format!("{text} (cut)"));
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.said.lock().unwrap().push(text.to_string());
            if text == "fail" {
                return Err("no voice".into());
            }
            Ok(())
        }
    }

    fn wait_until(what: &str, f: impl Fn() -> bool) {
        let t = crate::Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sentences_are_said_in_order_and_a_hush_drops_the_rest() {
        let said = Arc::new(Mutex::new(Vec::new()));
        let activity = Arc::new(Activity::default());
        let mut s = Speaker::new(
            activity.clone(),
            Box::new(Notes {
                said: said.clone(),
                ms: 60,
            }),
        );
        let p = Prefs::default();
        let h = activity.hushes();
        for t in ["one", "two"] {
            s.say(t.into(), &p, h);
        }
        wait_until("both said", || said.lock().unwrap().len() == 2);
        assert_eq!(*said.lock().unwrap(), ["one", "two"]);
        wait_until("quiet", || !activity.status().speaking);

        for t in ["three", "four", "five"] {
            s.say(t.into(), &p, h);
        }
        wait_until("speaking", || activity.status().speaking);
        s.hush();
        s.say("late".into(), &p, h);
        wait_until("quiet again", || !activity.status().speaking);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            *said.lock().unwrap(),
            ["one", "two", "three (cut)"],
            "cut off; the queued and the late are dropped"
        );

        s.say("fail".into(), &p, activity.hushes());
        wait_until("the failure reported", || s.take_problem().is_some());
    }
}
