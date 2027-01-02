//! A MIDI track's instrument with its notes: wraps the instrument's
//! processor and plays the track's clips into it, sample-exact, merged
//! with whatever the engine delivers (live keys, parameter changes).
//!
//! Notes, expression (sustain pedal, mod wheel, pitch bend, aftertouch)
//! and per-note expression change without reloading the instrument: the
//! main thread publishes fresh, frame-sorted lists through a triple
//! buffer ([`NotesWriter::publish`]) and the audio thread takes the newest
//! at its next block, however many it missed while it was away. The lists
//! it gives up go back to the main thread, which drops them.
//! Each part brings an event buffer sized for its busiest block, so a
//! dense expressive part never outgrows the block's events.
//!
//! Expression is chased: when playback starts or jumps (a locate, a loop
//! wrap), each controller's last value before the new position is sent
//! at its first frame, after the engine's all-notes-off, so a pedal
//! pressed before the loop start still holds inside the loop. Per-note
//! expression needs no chase: notes are not restarted by a jump, and a
//! note that starts is sent its own start values with its note-on;
//! moves of a note that started before the jump are not sent (it is not
//! sounding).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use bitdepth_engine::triple::{triple, ReadEnd, WriteEnd};
use bitdepth_engine::{Event, EventKind, ProcessContext, Processor, Transport};

pub use crate::note_expr::TimedNoteExpr;

/// Events one block can carry from the engine, the notes and channel
/// expression (per-note expression adds its own busiest block's count).
const EVENTS: usize = 1024;
/// The block size a part is sized for before the engine has prepared
/// the sequencer (the engine's largest).
const UNPREPARED_BLOCK: usize = 4096;

/// One note in song frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed {
    pub on: u64,
    pub off: u64,
    pub key: u8,
    pub velocity: f32,
    /// Semitones from `key` at the start.
    pub tuning: f32,
    /// Names the note for its per-note expression; `NO_ID` without any.
    pub id: i32,
}

impl Timed {
    /// A plain note: no tuning, no id.
    pub fn new(on: u64, off: u64, key: u8, velocity: f32) -> Self {
        Self {
            on,
            off,
            key,
            velocity,
            tuning: 0.0,
            id: bitdepth_engine::event::NO_ID,
        }
    }
}

/// One controller move in song frames: an expression event kind
/// ([`EventKind::Cc`], [`EventKind::PitchBend`] or
/// [`EventKind::Pressure`]) at frame `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedExpr {
    pub at: u64,
    pub kind: EventKind,
}

/// A note as the audio thread searches the part: its times, key and
/// velocity (24 bytes, as before notes had ids: the binary search over
/// a part's notes touches no more memory than it did).
#[derive(Clone, Copy)]
struct Hot {
    on: u64,
    off: u64,
    key: u8,
    velocity: f32,
}

/// What one publish hands the audio thread.
struct Part {
    notes: Box<[Hot]>,
    /// Each note's tuning and id, by the same index as `notes` (read
    /// only when the note starts or ends).
    detail: Box<[(f32, i32)]>,
    expression: Box<[TimedExpr]>,
    note_expression: Box<[TimedNoteExpr]>,
    /// Longest note, frames: how far back a note-off can come from.
    longest: u64,
    /// An event buffer with room for this part's busiest block, swapped
    /// in with it when it is larger than the one in use.
    room: Vec<Event>,
}

impl Part {
    fn empty() -> Self {
        Part {
            notes: Box::new([]),
            detail: Box::new([]),
            expression: Box::new([]),
            note_expression: Box::new([]),
            longest: 0,
            room: Vec::new(),
        }
    }

    /// Events a block of `frames` may need: [`EVENTS`] plus the most
    /// per-note expression moves in any `frames` frames.
    fn capacity(&self, frames: usize) -> usize {
        let x = &self.note_expression;
        let (mut most, mut first) = (0, 0);
        for (last, e) in x.iter().enumerate() {
            while e.at - x[first].at >= frames as u64 {
                first += 1;
            }
            most = most.max(last + 1 - first);
        }
        EVENTS + most
    }
}

/// The main thread's end: publish a track's notes and expression.
pub struct NotesWriter {
    end: WriteEnd<Part>,
    /// The engine's largest block, from the sequencer's `prepare`.
    max_block: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
}

impl NotesWriter {
    /// Replace the notes, channel expression and per-note expression
    /// (any order): the newest publish is what plays. Old lists are
    /// dropped here.
    pub fn publish(
        &mut self,
        mut notes: Vec<Timed>,
        mut expression: Vec<TimedExpr>,
        mut note_expression: Vec<TimedNoteExpr>,
    ) {
        notes.sort_by_key(|n| n.on);
        expression.retain(|x| x.kind.is_expression());
        expression.sort_by_key(|x| x.at);
        // Stable: a note's moves keep their order at one frame.
        note_expression.sort_by_key(|x| x.at);
        // Measured here, not on the audio thread.
        let longest = notes.iter().map(|n| n.off - n.on).max().unwrap_or(0);
        let mut part = Part {
            notes: notes
                .iter()
                .map(|n| Hot {
                    on: n.on,
                    off: n.off,
                    key: n.key,
                    velocity: n.velocity,
                })
                .collect(),
            detail: notes.iter().map(|n| (n.tuning, n.id)).collect(),
            expression: expression.into_boxed_slice(),
            note_expression: note_expression.into_boxed_slice(),
            longest,
            room: Vec::new(),
        };
        let block = match self.max_block.load(Ordering::Acquire) {
            0 => UNPREPARED_BLOCK,
            n => n,
        };
        part.room = Vec::with_capacity(part.capacity(block));
        *self.end.slot() = part;
        self.end.publish();
    }

    /// Events the sequencer had no room for since it was made (0 unless
    /// a block outgrew its part's buffer; reported, never silent).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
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

/// Sort `events` by frame, stably and in place (insertion sort: the
/// block's sources arrive each in order, so it moves little, and unlike
/// the standard stable sort it never allocates).
fn sort_by_frame(events: &mut [Event]) {
    for i in 1..events.len() {
        let e = events[i];
        let mut j = i;
        while j > 0 && events[j - 1].frame > e.frame {
            events[j] = events[j - 1];
            j -= 1;
        }
        events[j] = e;
    }
}

pub struct Sequenced {
    inner: Box<dyn Processor>,
    part: ReadEnd<Part>,
    /// Where the next block starts if playback runs on; `None` when stopped.
    expected: Option<u64>,
    /// Where playback last started or jumped to: notes from here sound.
    since: u64,
    events: Vec<Event>,
    max_block: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
}

impl Sequenced {
    pub fn new(inner: Box<dyn Processor>) -> (Self, NotesWriter) {
        let (end, part) = triple([Part::empty(), Part::empty(), Part::empty()]);
        let (max_block, dropped) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicU64::new(0)));
        let s = Sequenced {
            inner,
            part,
            expected: None,
            since: 0,
            events: Vec::with_capacity(EVENTS),
            max_block: max_block.clone(),
            dropped: dropped.clone(),
        };
        (
            s,
            NotesWriter {
                end,
                max_block,
                dropped,
            },
        )
    }

    /// The notes and expression in `[pos, end)` as events, after the
    /// engine's own (and, on a start or jump, the chased expression).
    fn gather(&mut self, delivered: &[Event], t: Transport, frames: usize) {
        self.events.clear();
        let Self {
            part,
            events,
            dropped,
            since,
            expected,
            ..
        } = self;
        let part = part.get();
        let mut push = |e: Event| {
            if events.len() < events.capacity() {
                events.push(e);
            } else {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        };
        for e in delivered {
            push(*e);
        }
        if !t.playing {
            *expected = None;
            return;
        }
        let (pos, end) = (t.position, t.position + frames as u64);
        if *expected != Some(pos) {
            chase(part, pos, &mut push);
            *since = pos;
        }
        *expected = Some(end);
        let first = part.expression.partition_point(|x| x.at < pos);
        for x in part.expression[first..].iter().take_while(|x| x.at < end) {
            push(Event::new((x.at - pos) as u32, x.kind));
        }
        let from = part.notes.partition_point(|n| n.on + part.longest < pos);
        for (n, &(tuning, id)) in part.notes[from..]
            .iter()
            .zip(&part.detail[from..])
            .take_while(|(n, _)| n.on < end)
        {
            if n.on >= pos {
                push(Event::new(
                    (n.on - pos) as u32,
                    EventKind::NoteOn {
                        channel: 0,
                        key: n.key,
                        velocity: n.velocity,
                        tuning,
                        id,
                    },
                ));
            }
            if n.off >= pos && n.off < end {
                push(Event::new(
                    (n.off - pos) as u32,
                    EventKind::NoteOff {
                        channel: 0,
                        key: n.key,
                        velocity: 0.0,
                        id,
                    },
                ));
            }
        }
        // After the notes: at one frame a note-on comes before its moves.
        if !part.note_expression.is_empty() {
            let first = part.note_expression.partition_point(|x| x.at < pos);
            let since = *since;
            for x in part.note_expression[first..]
                .iter()
                .take_while(|x| x.at < end)
                .filter(|x| x.on >= since)
            {
                push(Event::new(
                    (x.at - pos) as u32,
                    EventKind::NoteExpr {
                        id: x.id,
                        channel: 0,
                        key: x.key,
                        kind: x.kind,
                        value: x.value,
                    },
                ));
            }
        }
        // Stable: at one frame, the engine's all-notes-off stays first,
        // expression before notes, a note-off before a later note-on of
        // the same key, and a note-on before its moves.
        sort_by_frame(events);
    }
}

/// Each controller's last value before `pos`, at frame 0.
fn chase(part: &Part, pos: u64, push: &mut impl FnMut(Event)) {
    let mut seen = [false; SLOTS];
    let before = part.expression.partition_point(|x| x.at < pos);
    for x in part.expression[..before].iter().rev() {
        let Some(s) = slot(&x.kind) else { continue };
        if !seen[s] {
            seen[s] = true;
            push(Event::new(0, x.kind));
        }
    }
}

impl Processor for Sequenced {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.max_block.store(max_block, Ordering::Release);
        let need = self.part.get().capacity(max_block);
        self.events.reserve(need.saturating_sub(self.events.len()));
        self.inner.prepare(sample_rate, max_block);
    }

    fn latency(&self) -> u32 {
        self.inner.latency()
    }

    fn tail(&self) -> Option<u32> {
        self.inner.tail()
    }

    /// Resets the instrument, and the next block starts playback afresh
    /// (controllers chased), as a fresh sequencer's first would.
    fn reset(&mut self) {
        self.expected = None;
        self.inner.reset();
    }

    /// Stopped, the notes come only as live events; playing, the sequencer
    /// makes them from the timeline, so it never sleeps.
    fn may_sleep(&self, transport: &bitdepth_engine::Transport) -> bool {
        !transport.playing && self.inner.may_sleep(transport)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        if self.part.refresh() {
            // The fresh part's larger buffer, if it brought one; the
            // smaller goes back with the part, to be dropped off the
            // audio thread.
            let fresh = self.part.get_mut();
            if fresh.room.capacity() > self.events.capacity() {
                std::mem::swap(&mut self.events, &mut fresh.room);
            }
        }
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
                harmony: None,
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
            vec![Timed::new(100, 300, 60, 0.8), Timed::new(10, 20, 62, 0.5)],
            vec![],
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
            w.publish(vec![Timed::new(0, 500, key, 1.0)], vec![], vec![]);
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
            vec![Timed::new(40, 200, 60, 1.0)],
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
            vec![],
        );
        let got = run(&mut s, &seen, &[0, 128, 256]);
        assert_eq!(
            got,
            vec![
                (0, Event::new(40, sustain(1.0))),
                (0, Event::new(40, EventKind::note_on(0, 60, 1.0))),
                (1, Event::new(22, bend)),
                (1, Event::new(72, EventKind::note_off(0, 60, 0.0))),
                (2, Event::new(44, sustain(0.0))),
            ]
        );
        // A jump back to 160 (a locate or loop wrap): the pedal and bend
        // set before it are sent again at its first frame, latest first.
        let chased = run(&mut s, &seen, &[160]);
        let off = EventKind::note_off(0, 60, 0.0);
        assert_eq!(
            chased,
            vec![
                (0, Event::new(0, bend)),
                (0, Event::new(0, sustain(1.0))),
                (0, Event::new(40, off))
            ]
        );
    }

    fn expr(at: u64, on: u64, id: i32, value: f32) -> TimedNoteExpr {
        TimedNoteExpr {
            at,
            on,
            id,
            key: 60,
            kind: bitdepth_engine::event::note_expr::PITCH,
            value,
        }
    }

    fn note(on: u64, off: u64, id: i32) -> Timed {
        Timed {
            id,
            tuning: 0.5,
            ..Timed::new(on, off, 60, 1.0)
        }
    }

    #[test]
    fn per_note_expression_follows_its_note_on_and_is_not_sent_for_a_note_started_before_a_jump() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
        w.publish(
            vec![note(10, 300, 4)],
            vec![],
            vec![
                expr(200, 10, 4, 2.0),
                expr(10, 10, 4, 0.0),
                expr(130, 10, 4, 1.0),
            ],
        );
        let got = run(&mut s, &seen, &[0, 128, 256]);
        let x = |value| EventKind::NoteExpr {
            id: 4,
            channel: 0,
            key: 60,
            kind: bitdepth_engine::event::note_expr::PITCH,
            value,
        };
        assert_eq!(
            got,
            vec![
                (
                    0,
                    Event::new(
                        10,
                        EventKind::NoteOn {
                            channel: 0,
                            key: 60,
                            velocity: 1.0,
                            tuning: 0.5,
                            id: 4
                        }
                    )
                ),
                (0, Event::new(10, x(0.0))),
                (1, Event::new(2, x(1.0))),
                (1, Event::new(72, x(2.0))),
                (
                    2,
                    Event::new(
                        44,
                        EventKind::NoteOff {
                            channel: 0,
                            key: 60,
                            velocity: 0.0,
                            id: 4
                        }
                    )
                ),
            ]
        );
        // A locate to 150, inside the note: it is not restarted, so its
        // moves are not sent (only its note-off, as before).
        let after = run(&mut s, &seen, &[150, 278]);
        assert!(
            after
                .iter()
                .all(|(_, e)| !matches!(e.kind, EventKind::NoteExpr { .. })),
            "{after:?}"
        );
    }

    #[test]
    fn a_dense_part_brings_room_for_its_busiest_block() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
        s.prepare(48_000.0, 128);
        // 16 voices, three kinds, a move every frame: 6144 moves a block.
        let notes: Vec<Timed> = (0..16).map(|i| note(0, 10_000, i)).collect();
        let moves: Vec<TimedNoteExpr> = (0..16)
            .flat_map(|i| (0..1024u64).flat_map(move |f| [expr(f, 0, i, f as f32); 3]))
            .collect();
        w.publish(notes, vec![], moves);
        let got = run(&mut s, &seen, &[0, 128]);
        assert_eq!(w.dropped(), 0);
        assert_eq!(got.len(), 16 + 2 * 128 * 16 * 3);
    }

    /// The 16-voice expressive part as the audio thread plays it never
    /// allocates (the armed allocator counts this thread's allocations).
    #[test]
    fn playing_a_16_voice_expressive_part_does_not_allocate() {
        let (mut s, mut w) = Sequenced::new(Box::new(Sink));
        s.prepare(48_000.0, 1031);
        let mut notes = Vec::new();
        let mut moves = Vec::new();
        for i in 0..16 {
            let on = 100 + 997 * i as u64;
            notes.push(note(on, on + 40_000, i));
            for k in 0..3u8 {
                for f in (on..on + 40_000).step_by(48) {
                    moves.push(TimedNoteExpr {
                        kind: k,
                        ..expr(f, on, i, (f % 1000) as f32 / 1000.0)
                    });
                }
            }
        }
        w.publish(notes, vec![], moves);
        let pool = bitdepth_engine::InlinePool;
        let mut out = [vec![0.0f32; 1031], vec![0.0f32; 1031]];
        let mut block = |s: &mut Sequenced, position: u64, frames: usize| {
            let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..frames]).collect();
            let mut cx = ProcessContext {
                inputs: &[],
                outputs: &mut outs,
                frames,
                events: &[],
                transport: Transport {
                    playing: true,
                    position,
                    ..Transport::default()
                },
                harmony: None,
                pool: &pool,
            };
            let outs_ptr = &mut cx;
            crate::alloc_guard::count(|| s.process(outs_ptr))
        };
        // The first block swaps the part in.
        assert_eq!(block(&mut s, 0, 64), 0);
        let (mut pos, mut allocations) = (64u64, 0);
        for i in 0..200 {
            let frames = if i % 2 == 0 { 1031 } else { 64 };
            allocations += block(&mut s, pos, frames);
            pos += frames as u64;
        }
        // A jump (chase) too.
        allocations += block(&mut s, 5_000, 1031);
        assert_eq!(allocations, 0);
        assert_eq!(w.dropped(), 0);
    }

    struct Sink;

    impl Processor for Sink {
        fn prepare(&mut self, _: f64, _: usize) {}
        fn tail(&self) -> Option<u32> {
            None
        }
        fn process(&mut self, _: &mut ProcessContext) {}
    }

    #[test]
    fn the_searched_notes_stay_24_bytes() {
        // The per-block binary search walks these; ids and tuning live
        // apart so a part without expression costs what it did.
        assert_eq!(std::mem::size_of::<Hot>(), 24);
    }

    #[test]
    fn sorting_by_frame_is_stable() {
        let e = |frame, key| Event::new(frame, EventKind::note_on(0, key, 1.0));
        let mut v = [e(5, 1), e(2, 2), e(5, 3), e(0, 4), e(2, 5)];
        sort_by_frame(&mut v);
        assert_eq!(v, [e(0, 4), e(2, 2), e(2, 5), e(5, 1), e(5, 3)]);
    }
}
