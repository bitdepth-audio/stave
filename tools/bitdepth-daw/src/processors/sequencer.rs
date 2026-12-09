//! A MIDI track's instrument with its notes: wraps the instrument's
//! processor and plays the track's clips into it, sample-exact, merged
//! with whatever the engine delivers (live keys, parameter changes).
//!
//! Notes and expression (sustain pedal, mod wheel, pitch bend,
//! aftertouch) change without reloading the instrument: the main thread
//! publishes fresh, frame-sorted lists through a triple buffer
//! ([`NotesWriter::publish`]) and the audio thread takes the newest at its
//! next block, however many it missed while it was away. The lists it
//! gives up go back to the main thread, which drops them.
//!
//! Expression is chased: when playback starts or jumps (a locate, a loop
//! wrap), each controller's last value before the new position is sent
//! at its first frame, after the engine's all-notes-off, so a pedal
//! pressed before the loop start still holds inside the loop.

use bitdepth_engine::triple::{triple, ReadEnd, WriteEnd};
use bitdepth_engine::{Event, EventKind, ProcessContext, Processor, Transport};

/// Events one block can carry (engine-delivered plus the clip's).
const EVENTS: usize = 1024;

/// One note in song frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed {
    pub on: u64,
    pub off: u64,
    pub key: u8,
    pub velocity: f32,
}

/// One controller move in song frames: an expression event kind
/// ([`EventKind::Cc`], [`EventKind::PitchBend`] or
/// [`EventKind::Pressure`]) at frame `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedExpr {
    pub at: u64,
    pub kind: EventKind,
}

/// What one publish hands the audio thread.
struct Part {
    notes: Box<[Timed]>,
    expression: Box<[TimedExpr]>,
    /// Longest note, frames: how far back a note-off can come from.
    longest: u64,
}

/// The main thread's end: publish a track's notes and expression.
pub struct NotesWriter {
    end: WriteEnd<Part>,
}

impl NotesWriter {
    /// Replace the notes and expression (any order): the newest publish
    /// is what plays. Old lists are dropped here.
    pub fn publish(&mut self, mut notes: Vec<Timed>, mut expression: Vec<TimedExpr>) {
        notes.sort_by_key(|n| n.on);
        expression.retain(|x| x.kind.is_expression());
        expression.sort_by_key(|x| x.at);
        // Measured here, not on the audio thread.
        let longest = notes.iter().map(|n| n.off - n.on).max().unwrap_or(0);
        *self.end.slot() = Part {
            notes: notes.into_boxed_slice(),
            expression: expression.into_boxed_slice(),
            longest,
        };
        self.end.publish();
    }
}

/// Which controller an expression event moves (its channel aside): CCs
/// 0..=127, then pitch bend, then pressure.
fn slot(kind: &EventKind) -> Option<usize> {
    match *kind {
        EventKind::Cc { cc, .. } => Some(usize::from(cc & 0x7F)),
        EventKind::PitchBend { .. } => Some(128),
        EventKind::Pressure { .. } => Some(129),
        _ => None,
    }
}

const SLOTS: usize = 130;

pub struct Sequenced {
    inner: Box<dyn Processor>,
    part: ReadEnd<Part>,
    /// Where the next block starts if playback runs on; `None` when stopped.
    expected: Option<u64>,
    events: Vec<Event>,
    /// `(frame, place in the gathered list)` of each event: what the
    /// block's sort orders, in memory held from the start.
    order: Vec<(u32, u32)>,
    /// The events in that order, before they change places with `events`.
    sorted: Vec<Event>,
}

impl Sequenced {
    pub fn new(inner: Box<dyn Processor>) -> (Self, NotesWriter) {
        let empty = || Part {
            notes: Box::new([]),
            expression: Box::new([]),
            longest: 0,
        };
        let (end, part) = triple([empty(), empty(), empty()]);
        let s = Sequenced {
            inner,
            part,
            expected: None,
            events: Vec::with_capacity(EVENTS),
            order: Vec::with_capacity(EVENTS),
            sorted: Vec::with_capacity(EVENTS),
        };
        (s, NotesWriter { end })
    }

    /// The notes and expression in `[pos, end)` as events, after the
    /// engine's own (and, on a start or jump, the chased expression).
    fn gather(&mut self, delivered: &[Event], t: Transport, frames: usize) {
        self.events.clear();
        let room = |e: &Vec<Event>| e.len() < e.capacity();
        for e in delivered {
            if room(&self.events) {
                self.events.push(*e);
            }
        }
        if !t.playing {
            self.expected = None;
            return;
        }
        let (pos, end) = (t.position, t.position + frames as u64);
        if self.expected != Some(pos) {
            self.chase(pos);
        }
        self.expected = Some(end);
        let part = self.part.get();
        let first = part.expression.partition_point(|x| x.at < pos);
        for x in part.expression[first..].iter().take_while(|x| x.at < end) {
            if room(&self.events) {
                self.events.push(Event::new((x.at - pos) as u32, x.kind));
            }
        }
        let from = part.notes.partition_point(|n| n.on + part.longest < pos);
        for n in part.notes[from..].iter().take_while(|n| n.on < end) {
            if n.on >= pos && room(&self.events) {
                self.events.push(Event::new(
                    (n.on - pos) as u32,
                    EventKind::NoteOn {
                        channel: 0,
                        key: n.key,
                        velocity: n.velocity,
                    },
                ));
            }
            if n.off >= pos && n.off < end && room(&self.events) {
                self.events.push(Event::new(
                    (n.off - pos) as u32,
                    EventKind::NoteOff {
                        channel: 0,
                        key: n.key,
                        velocity: 0.0,
                    },
                ));
            }
        }
        // At one frame the gathered order stands: the engine's
        // all-notes-off first, expression before notes, and a note-off
        // before a later note-on of the same key. The place in the list
        // is part of the key, so no two keys are equal and an in-place
        // sort keeps that order; the standard stable sort takes its
        // scratch memory from the heap past about 170 events.
        self.order.clear();
        self.order
            .extend((0u32..).zip(&self.events).map(|(i, e)| (e.frame, i)));
        self.order.sort_unstable();
        self.sorted.clear();
        self.sorted
            .extend(self.order.iter().map(|&(_, i)| self.events[i as usize]));
        std::mem::swap(&mut self.events, &mut self.sorted);
    }

    /// Each controller's last value before `pos`, at frame 0.
    fn chase(&mut self, pos: u64) {
        let mut seen = [false; SLOTS];
        let part = self.part.get();
        let before = part.expression.partition_point(|x| x.at < pos);
        for x in part.expression[..before].iter().rev() {
            let Some(s) = slot(&x.kind) else { continue };
            if !seen[s] && self.events.len() < self.events.capacity() {
                seen[s] = true;
                self.events.push(Event::new(0, x.kind));
            }
        }
    }
}

impl Processor for Sequenced {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.inner.prepare(sample_rate, max_block);
    }

    fn latency(&self) -> u32 {
        self.inner.latency()
    }

    fn tail(&self) -> Option<u32> {
        self.inner.tail()
    }

    /// Stopped, the notes come only as live events; playing, the sequencer
    /// makes them from the timeline, so it never sleeps.
    fn may_sleep(&self, transport: &bitdepth_engine::Transport) -> bool {
        !transport.playing && self.inner.may_sleep(transport)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        self.part.refresh();
        self.gather(cx.events, cx.transport, cx.frames);
        // The inner processor sees the same buffers with the merged events.
        let delivered = cx.events;
        // SAFETY: `self.events` is not touched until `inner.process`
        // returns (only `self.inner` is borrowed meanwhile), and the
        // context gets its own events back before this call ends, so the
        // widened borrow never outlives the data.
        cx.events = unsafe { &*(self.events.as_slice() as *const [Event]) };
        self.inner.process(cx);
        cx.events = delivered;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records the events it was given.
    struct Spy(std::sync::Arc<std::sync::Mutex<Vec<Event>>>);

    impl Processor for Spy {
        fn prepare(&mut self, _: f64, _: usize) {}
        fn tail(&self) -> Option<u32> {
            None
        }
        fn process(&mut self, cx: &mut ProcessContext) {
            self.0.lock().unwrap().extend_from_slice(cx.events);
        }
    }

    /// Run `s` over blocks of 128 frames starting at the given positions;
    /// every event it passed on, with the block it came in.
    fn run(
        s: &mut Sequenced,
        seen: &std::sync::Mutex<Vec<Event>>,
        starts: &[u64],
    ) -> Vec<(usize, Event)> {
        let pool = bitdepth_engine::InlinePool;
        let mut out = [vec![0.0f32; 128], vec![0.0f32; 128]];
        let mut got = Vec::new();
        for (b, &position) in starts.iter().enumerate() {
            let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| o.as_mut_slice()).collect();
            let t = Transport {
                playing: true,
                position,
                ..Transport::default()
            };
            let mut cx = ProcessContext {
                inputs: &[],
                outputs: &mut outs,
                frames: 128,
                events: &[],
                transport: t,
                pool: &pool,
            };
            s.process(&mut cx);
            got.extend(seen.lock().unwrap().drain(..).map(|e| (b, e)));
        }
        got
    }

    #[test]
    fn plays_notes_at_their_frames_across_blocks() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
        w.publish(
            vec![
                Timed {
                    on: 100,
                    off: 300,
                    key: 60,
                    velocity: 0.8,
                },
                Timed {
                    on: 10,
                    off: 20,
                    key: 62,
                    velocity: 0.5,
                },
            ],
            vec![],
        );
        let got: Vec<(u32, bool, u8)> = run(&mut s, &seen, &[0, 128, 256])
            .into_iter()
            .map(|(_, e)| match e.kind {
                EventKind::NoteOn { key, .. } => (e.frame, true, key),
                EventKind::NoteOff { key, .. } => (e.frame, false, key),
                _ => (e.frame, false, 0),
            })
            .collect();
        // 62 on at 10, off at 20; 60 on at 100; off at 300 = block 2, frame 44.
        assert_eq!(
            got,
            vec![
                (10, true, 62),
                (20, false, 62),
                (100, true, 60),
                (44, false, 60)
            ]
        );
    }

    /// Six edits while the audio thread is away (the device stopped, the
    /// engine lent to a render, the node asleep): it plays the sixth.
    #[test]
    fn the_newest_publish_plays_however_many_the_audio_thread_missed() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
        for key in 60..66 {
            w.publish(
                vec![Timed {
                    on: 0,
                    off: 500,
                    key,
                    velocity: 1.0,
                }],
                vec![],
            );
        }
        let keys: Vec<u8> = run(&mut s, &seen, &[0])
            .into_iter()
            .filter_map(|(_, e)| match e.kind {
                EventKind::NoteOn { key, .. } => Some(key),
                _ => None,
            })
            .collect();
        assert_eq!(keys, vec![65]);
    }

    #[test]
    fn plays_expression_at_its_frames_before_notes_and_chases_it_on_a_jump() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
        let sustain = |value| EventKind::Cc {
            channel: 0,
            cc: 64,
            value,
        };
        let bend = EventKind::PitchBend {
            channel: 0,
            value: 0.5,
        };
        w.publish(
            vec![Timed {
                on: 40,
                off: 200,
                key: 60,
                velocity: 1.0,
            }],
            vec![
                TimedExpr {
                    at: 300,
                    kind: sustain(0.0),
                },
                TimedExpr {
                    at: 40,
                    kind: sustain(1.0),
                },
                TimedExpr {
                    at: 150,
                    kind: bend,
                },
                TimedExpr {
                    at: 160,
                    kind: EventKind::AllNotesOff,
                }, // not expression: dropped
            ],
        );
        let got = run(&mut s, &seen, &[0, 128, 256]);
        assert_eq!(
            got,
            vec![
                (0, Event::new(40, sustain(1.0))),
                (
                    0,
                    Event::new(
                        40,
                        EventKind::NoteOn {
                            channel: 0,
                            key: 60,
                            velocity: 1.0
                        }
                    )
                ),
                (1, Event::new(22, bend)),
                (
                    1,
                    Event::new(
                        72,
                        EventKind::NoteOff {
                            channel: 0,
                            key: 60,
                            velocity: 0.0
                        }
                    )
                ),
                (2, Event::new(44, sustain(0.0))),
            ]
        );
        // A jump back to 160 (a locate or loop wrap): the pedal and bend
        // set before it are sent again at its first frame, latest first.
        let chased = run(&mut s, &seen, &[160]);
        let off = EventKind::NoteOff {
            channel: 0,
            key: 60,
            velocity: 0.0,
        };
        assert_eq!(
            chased,
            vec![
                (0, Event::new(0, bend)),
                (0, Event::new(0, sustain(1.0))),
                (0, Event::new(40, off))
            ]
        );
    }
}
