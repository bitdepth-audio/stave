//! The no-alloc check: the full process loop under an
//! allocation-panicking guard while every parameter sweeps its range,
//! each on its own sine, block by block (`plugin_checks!` mounts it).
//! The TEST BINARY must install `assert_no_alloc::AllocDisabler` as
//! its global allocator — the guard cannot fire otherwise.

use assert_no_alloc::assert_no_alloc;
use stave::mpe::{Decoder, Encoder, EncoderConfig, Midi2Encoder};
use stave::params::AnyParam;
use stave::ump::{Attribute, ChannelVoice, Message};
use stave::{
    Event, EventKind, ExpressionEvent, ExpressionKind, NoteEvent, NoteExpressionKind, NoteKind,
    NoteRef, Plugin,
};
use stave_measure::signal::{Noise, Signal, Sine};

use crate::PluginHarness;

#[derive(Clone, Debug)]
pub struct NoAllocConfig {
    pub sample_rate: f32,
    pub block_size: usize,
    /// Outside the guard: first-block registrations, initial structural
    /// builds, ring priming.
    pub warmup_blocks: usize,
    /// Inside the guard, with every wiggled param moving each block.
    pub guarded_blocks: usize,
    /// Effects hear noise plus a tone on every input channel.
    pub noise: Noise,
    pub tone_hz: f64,
    pub tone_amplitude: f64,
    /// Instruments run under a NOTE STORM: each block a new note on and
    /// the note from `storm_release_after` blocks ago off, cycling keys
    /// past any sane voice pool, or the steal path never runs under the
    /// guard. The player's controllers move with it: the sustain pedal
    /// down and up every few blocks (holding, then releasing, a pile of
    /// notes), and the bend, mod wheel and pressure on their own sines.
    /// Every note sounding, held or released, moves each per-note
    /// expression the plugin declares, every block. The storm's MIDI also
    /// goes through an MPE [`Decoder`] and back
    /// through an [`Encoder`] (and a [`Midi2Encoder`]) inside the guard, so
    /// the wrappers' MIDI paths are proven allocation-free with it.
    pub storm_release_after: usize,
    pub velocity: f64,
}

impl Default for NoAllocConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            block_size: 256,
            warmup_blocks: 32,
            guarded_blocks: 64,
            noise: Noise {
                seed: 0x2545_F491,
                amplitude: 0.4,
            },
            tone_hz: 100.0,
            tone_amplitude: 0.3,
            storm_release_after: 3,
            velocity: 0.9,
        }
    }
}

/// Keys the storm cycles through: a fifth apart, wrapping over four
/// octaves from C2.
fn storm_key(block: usize) -> i16 {
    36 + (block as i16 * 7) % 48
}

pub fn check_no_alloc<P: Plugin>(name: &str, config: &NoAllocConfig) {
    let block = config.block_size;
    let total = config.warmup_blocks + config.guarded_blocks;
    let mut h = PluginHarness::<P>::new(config.sample_rate, block);
    let is_instrument = h.input_channels() == 0;

    let note = |kind, b: usize| Event {
        frame: 0,
        kind: EventKind::Note(NoteEvent {
            kind,
            key: storm_key(b),
            channel: 0,
            velocity: config.velocity,
            note_id: b as i32,
            tuning: 0.0,
        }),
    };
    let expression = |b: usize| {
        let wave = |k: f64| (b as f64 * 0.21 + k).sin();
        [
            ExpressionKind::Cc {
                cc: 64,
                value: if b / 5 % 2 == 0 { 1.0 } else { 0.0 },
            },
            ExpressionKind::PitchBend(wave(0.0)),
            ExpressionKind::Cc {
                cc: 1,
                value: 0.5 + 0.5 * wave(1.0),
            },
            ExpressionKind::Pressure(0.5 + 0.5 * wave(2.0)),
        ]
        .map(|kind| Event::expression(0, ExpressionEvent::new(kind)))
    };
    // Built outside the guard, replayed inside.
    let storm: Vec<Vec<Event>> = (0..total)
        .map(|b| {
            if !is_instrument {
                return vec![];
            }
            let mut events = expression(b).to_vec();
            events.push(note(NoteKind::On, b));
            if let Some(old) = b.checked_sub(config.storm_release_after) {
                events.push(note(NoteKind::Off, old));
            }
            for id in b.saturating_sub(2 * config.storm_release_after)..=b {
                for (k, &kind) in P::NOTE_EXPRESSIONS.iter().enumerate() {
                    let wave = (b as f32 * 0.3 + id as f32 + k as f32).sin();
                    let value = if kind == NoteExpressionKind::Pitch {
                        2.0 * wave
                    } else {
                        0.5 + 0.5 * wave
                    };
                    events.push(Event::note_expression(
                        0,
                        NoteRef::id(id as i32),
                        kind,
                        value,
                    ));
                }
            }
            events
        })
        .collect();
    let tone = Sine {
        frequency_hz: config.tone_hz,
        amplitude: config.tone_amplitude,
        sample_rate: f64::from(config.sample_rate),
    };
    let input: Vec<f32> = (0..(total * block) as u64)
        .map(|f| config.noise.at(0, f) + tone.at(0, f))
        .collect();

    let table = h.table();
    let params: Vec<&dyn AnyParam> = (0..table.count())
        .filter_map(|i| table.by_index(i))
        .collect();
    let run_block = |h: &mut PluginHarness<P>, b: usize| {
        for ch in h.inputs_mut() {
            ch.copy_from_slice(&input[b * block..(b + 1) * block]);
        }
        h.process(&storm[b]);
        assert!(
            h.outputs().iter().all(|ch| ch[block - 1].is_finite()),
            "{name}: non-finite output"
        );
    };

    for b in 0..config.warmup_blocks {
        run_block(&mut h, b);
    }
    // The MIDI the storm would be on the wire (MPE, and MIDI 2.0 per-note
    // packets), and somewhere to decode it to, built outside the guard.
    let mut encoder = Encoder::new(EncoderConfig::default());
    let mut midi2 = Midi2Encoder::new();
    let mut decoder = Decoder::new();
    let mut wire: Vec<[u8; 3]> = Vec::with_capacity(4096);
    let mut wire2: Vec<[u32; 2]> = Vec::with_capacity(4096);
    let mut decoded: Vec<Event> = Vec::with_capacity(4096);
    encoder.start(&mut |m| wire.push(m));
    let packets: Vec<[u32; 2]> = (0..64u8)
        .map(|k| {
            let message = match k % 4 {
                0 => Message::NoteOn {
                    key: 40 + k,
                    velocity: 0x9000,
                    attribute: Attribute::Pitch(u16::from(40 + k) << 9 | 100),
                },
                1 => Message::PerNotePitchBend {
                    key: 39 + k,
                    value: 0x9000_0000,
                },
                2 => Message::AssignablePerNote {
                    key: 38 + k,
                    index: 74,
                    value: 0x4000_0000,
                },
                _ => Message::NoteOff {
                    key: 37 + k,
                    velocity: 0,
                    attribute: Attribute::None,
                },
            };
            ChannelVoice {
                group: 0,
                channel: k % 16,
                message,
            }
            .to_words()
        })
        .collect();
    assert_no_alloc(|| {
        for b in 0..config.guarded_blocks {
            wire.clear();
            decoded.clear();
            wire2.clear();
            for e in &storm[config.warmup_blocks + b] {
                encoder.encode(e, &mut |m| wire.push(m));
                midi2.encode(e, &mut |m| wire2.push(m.to_words()));
            }
            for m in &wire {
                decoder.midi1(0, m[0], m[1], m[2], &mut |e| decoded.push(e));
            }
            for p in &wire2 {
                decoder.ump(0, p, &mut |e| decoded.push(e));
            }
            for p in &packets {
                decoder.ump(0, p, &mut |e| decoded.push(e));
            }
            // Each param on its own sine through its full range.
            for (k, p) in params.iter().enumerate() {
                let t = (b as f64 * 0.13 + k as f64 * 0.37).sin() * 0.5 + 0.5;
                p.set_value(p.denormalize(t));
            }
            run_block(&mut h, config.warmup_blocks + b);
        }
    });
}
