//! A block full of events reaches the instrument ordered by frame, the
//! gathered order kept at each frame, and gathering and ordering it
//! never allocates (assert_no_alloc).

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_daw::processors::{Sequenced, Timed, TimedExpr};
use bitdepth_engine::{Event, EventKind, InlinePool, ProcessContext, Processor, Transport};
use std::sync::{Arc, Mutex};

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

const FRAMES: usize = 128;

/// Records the events it was given.
struct Spy(Arc<Mutex<Vec<Event>>>);

impl Processor for Spy {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.0.lock().unwrap().extend_from_slice(cx.events);
    }
}

/// Takes its events and does nothing.
struct Quiet;

impl Processor for Quiet {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        std::hint::black_box(cx.events);
    }
}

/// `notes` notes and `moves` controller moves inside each of `blocks`
/// blocks, on scrambled frames many of them share, each note ending in
/// the block it starts in.
fn part(notes: usize, moves: usize, blocks: u64) -> (Vec<Timed>, Vec<TimedExpr>) {
    let mut lcg = 12_345u32;
    let mut next = |below: u32| {
        lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (lcg >> 8) % below
    };
    let (mut timed, mut expression) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let start = b * FRAMES as u64;
        for k in 0..notes {
            let on = start + u64::from(next(100));
            timed.push(Timed {
                on,
                off: on + 1 + u64::from(next(27)),
                key: next(100) as u8,
                velocity: k as f32 / notes as f32,
            });
        }
        for k in 0..moves {
            let value = k as f32 / moves as f32;
            expression.push(TimedExpr {
                at: start + u64::from(next(FRAMES as u32)),
                kind: match k % 3 {
                    0 => EventKind::Cc {
                        channel: 0,
                        cc: next(120) as u8,
                        value,
                    },
                    1 => EventKind::PitchBend { channel: 0, value },
                    _ => EventKind::Pressure { channel: 0, value },
                },
            });
        }
    }
    (timed, expression)
}

/// What the engine delivers with each block, sorted by frame.
fn delivered() -> [Event; 4] {
    let param = |index, value| EventKind::Param { index, value };
    [
        Event::new(0, EventKind::AllNotesOff),
        Event::new(5, param(3, 0.25)),
        Event::new(5, param(4, 0.5)),
        Event::new(
            77,
            EventKind::NoteOn {
                channel: 0,
                key: 61,
                velocity: 0.9,
            },
        ),
    ]
}

/// Play the blocks starting at `positions` through `s`.
fn play(s: &mut Sequenced, positions: impl Iterator<Item = u64>) {
    let pool = InlinePool;
    let events = delivered();
    let mut out = [[0.0f32; FRAMES]; 2];
    for position in positions {
        let [left, right] = &mut out;
        let mut outs: [&mut [f32]; 2] = [left, right];
        let mut cx = ProcessContext {
            inputs: &[],
            outputs: &mut outs,
            frames: FRAMES,
            events: &events,
            transport: Transport {
                playing: true,
                position,
                ..Transport::default()
            },
            pool: &pool,
        };
        s.process(&mut cx);
    }
}

/// 954 events in one block: the engine's, then the expression in time
/// order, then each note's on and off in the notes' time order, sorted
/// by frame with that order kept wherever frames are equal.
#[test]
fn a_full_block_keeps_the_gathered_order_at_each_frame() {
    let (mut notes, mut expression) = part(400, 150, 1);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (mut s, mut w) = Sequenced::new(Box::new(Spy(seen.clone())));
    w.publish(notes.clone(), expression.clone());
    play(&mut s, [0].into_iter());

    notes.sort_by_key(|n| n.on);
    expression.sort_by_key(|x| x.at);
    let mut expected = delivered().to_vec();
    expected.extend(expression.iter().map(|x| Event::new(x.at as u32, x.kind)));
    for n in &notes {
        let note = |frame: u64, kind| Event::new(frame as u32, kind);
        expected.push(note(
            n.on,
            EventKind::NoteOn {
                channel: 0,
                key: n.key,
                velocity: n.velocity,
            },
        ));
        expected.push(note(
            n.off,
            EventKind::NoteOff {
                channel: 0,
                key: n.key,
                velocity: 0.0,
            },
        ));
    }
    expected.sort_by_key(|e| e.frame);
    assert_eq!(expected.len(), 954);
    assert_eq!(*seen.lock().unwrap(), expected);
}

/// Blocks from a few events to more than a block can carry (the surplus
/// is dropped), a jump back among them: no allocation.
#[test]
fn gathering_a_block_never_allocates() {
    for (notes, moves) in [(2, 1), (100, 40), (400, 150), (700, 200)] {
        let (timed, expression) = part(notes, moves, 8);
        let (mut s, mut w) = Sequenced::new(Box::new(Quiet));
        w.publish(timed, expression);
        assert_no_alloc(|| {
            play(
                &mut s,
                [0, 1, 2, 3, 1, 2, 7].into_iter().map(|b| b * FRAMES as u64),
            );
        });
    }
}
