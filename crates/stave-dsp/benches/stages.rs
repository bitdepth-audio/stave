//! A representative set of stave-dsp stages as one runnable harness
//! (DSP.md P2, P3): a filter, the SVF, the oversampler (2× to 16×, the
//! factors circuits ship at), the FFT and the convolver, the triode
//! stage and the diode clipper, one plugin-sized chain, the expensive
//! models — the tape machine, and the two op-amp pedals and the Moog
//! 904-A ladder solved whole by `Circuit<Dk>` — and Neural Amp Modeler's
//! standard WaveNet, each run
//! block by block over the same seeded noise.
//!
//! After those come the stages real use runs every sample: Bloom's
//! channel strip and main limiter as `tools/bitdepth-daw` builds them,
//! and the shared stages the shipped plugins hold in their sample loops
//! (delay reads, followers, crossovers, saturators, reverbs, the voice
//! primitives), each configured as a plugin configures it.
//!
//! ```text
//! stages list                   the stage ids, one per line, with what each is
//! stages count ID SAMPLES       run exactly SAMPLES samples (scripts/icount.sh)
//! stages run ID SECONDS         run for SECONDS of wall clock (scripts/profile.sh)
//! cargo bench -p stave-dsp --bench stages    a rough ns/sample of each
//! ```
//!
//! `scripts/icount.sh` counts the instructions `count` executes under
//! cachegrind at two lengths and takes the difference, so construction,
//! `prepare` and process start-up cancel and what is left is exactly the
//! per-sample cost, deterministic to the instruction. CI holds every
//! stage to the committed baseline `benches/stages.icount`.

use std::hint::black_box;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use stave_dsp::circuit::methods::dk::Dk;
use stave_dsp::circuit::topologies::push_pull::PentodePair;
use stave_dsp::circuit::{topologies, Circuit, Netlist};
use stave_dsp::effects::dynamics::{Compressor, GainComputer, Limiter, Peaks, Topology};
use stave_dsp::effects::eq::{Band, MinimumPhase};
use stave_dsp::effects::reverb::{Fdn, Mixing};
use stave_dsp::learned::nam;
use stave_dsp::physical::tape::{Chowdhury, Machine};
use stave_dsp::primitives::spectral::{Complex, Head};
use stave_dsp::units::Hz;
use stave_dsp::units::{db, hz, ms, seconds};
use stave_dsp::{
    Adsr, AdsrConfig, Biquad, Convolver, Coupler, DelayAllpass, DelayLine, DiodeClipper,
    DiodeClipperConfig, EnvelopeFollower, EnvelopeTimes, Fft, FilterSpec, Hysteresis,
    ImpulseResponse, Lag, LinkwitzRiley4, NonlinearRc, OnePole, Osc, Oversampled, Oversampled2x,
    PairSolver, PassiveToneControlPositions, PassiveToneStack, PassiveToneStackComponents,
    PushPull, RcClipperConfig, Serial, Shockley, Slew, SmoothSat, Stage, Svf, Triode, Waveform,
    Xorshift32,
};

const RATE: f32 = 48_000.0;
/// The block most stages run in (a host's typical buffer).
const BLOCK: usize = 256;
/// Length of the noise the blocks are cut from: a multiple of every block.
const NOISE: usize = 1 << 16;

/// One block, processed in place.
type Process = Box<dyn FnMut(&mut [f32])>;

struct Entry {
    id: &'static str,
    what: &'static str,
    /// Samples per call; `count`'s lengths are multiples of it.
    block: usize,
    build: fn() -> Process,
}

/// A prepared stage, run through its block form.
fn stage(mut s: impl Stage + 'static) -> Process {
    s.prepare(RATE);
    Box::new(move |b| s.process(b))
}

/// Nothing: the oversampler's own cost.
#[derive(Clone)]
struct Wire;

impl Stage for Wire {
    fn tick(&mut self, x: f32) -> f32 {
        x
    }
}

/// LCG noise in ±0.3, the datasheet's stimulus.
fn noise(len: usize) -> Vec<f32> {
    let mut lcg: u32 = 7;
    (0..len)
        .map(|_| {
            lcg = lcg.wrapping_mul(1664525).wrapping_add(1013904223);
            ((lcg >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * 0.3
        })
        .collect()
}

fn convolver(taps: usize, block: usize, head: Head) -> Process {
    let ir = ImpulseResponse::mono(&noise(taps));
    stage(Convolver::uniform(&ir, block, head))
}

fn diode_clipper(solver: PairSolver) -> DiodeClipper {
    DiodeClipper::new(DiodeClipperConfig {
        input_ohms: 2.2e3,
        capacitor_farads: 10e-9,
        diode: Shockley::N4148,
        solver,
    })
}

/// A 5150-style passive tone stack at noon.
fn tone_stack() -> PassiveToneStack {
    let mut stack = PassiveToneStack::new(PassiveToneStackComponents {
        treble_capacitance_farads: 250e-12,
        bass_capacitance_farads: 100e-9,
        midrange_capacitance_farads: 47e-9,
        treble_potentiometer_ohms: 250e3,
        bass_potentiometer_ohms: 1e6,
        midrange_potentiometer_ohms: 25e3,
        slope_resistance_ohms: 100e3,
    });
    stack.set_controls(PassiveToneControlPositions::new(0.5, 0.5, 0.5));
    stack
}

/// A classic circuit's topology as `Circuit<Dk>`, its `vin` driven by
/// the input (the datasheet's `Circuit<Dk>` lines).
fn driven(netlist: Netlist) -> Process {
    let mut c = Circuit::<Dk>::new(&netlist).expect("the topology builds");
    c.drive("vin").expect("the topology has vin");
    stage(c)
}

/// Neural Amp Modeler's standard WaveNet (16 + 8 channels, 2 × 10
/// layers, kernel 3, dilations 1..512), weights in ±0.5 from an LCG —
/// the datasheet's "WaveNet (NAM standard)".
fn wavenet() -> Process {
    let array = |input: u32, channels: u32, head: u32, bias: bool| {
        format!(
            r#"{{"input_size":{input},"condition_size":1,"channels":{channels},"head_size":{head},
            "kernel_size":3,"dilations":[1,2,4,8,16,32,64,128,256,512],"activation":"Tanh","gated":false,"head_bias":{bias}}}"#
        )
    };
    let template = format!(
        r#"{{"version":"0.5.4","architecture":"WaveNet","sample_rate":48000,
        "config":{{"layers":[{},{}],"head":null,"head_scale":0.02}},"weights":WEIGHTS}}"#,
        array(1, 16, 8, false),
        array(16, 8, 1, true)
    );
    let expected = match nam::parse(&template.replace("WEIGHTS", "[]")) {
        Err(stave_dsp::learned::LoadError::Weights { expected, .. }) => expected,
        other => panic!("{other:?}"),
    };
    let mut lcg: u32 = 11;
    let w: Vec<String> = (0..expected)
        .map(|_| {
            lcg = lcg.wrapping_mul(1664525).wrapping_add(1013904223);
            format!("{:.3}", (lcg >> 8) as f32 / (1u32 << 24) as f32 - 0.5)
        })
        .collect();
    let file = template.replace("WEIGHTS", &format!("[{}]", w.join(",")));
    stage(nam::parse(&file).expect("the network loads").network)
}

/// The swept Svf's loop: a retune and a tick per sample, the shape of a
/// modulated filter. Out of line so its assembly can be read by name
/// (`objdump -d --disassemble=<mangled svf_swept>`): DSP.md U4's
/// zero-cost check compares it before and after the setters took units.
#[inline(never)]
fn svf_swept(svf: &mut Svf, phase: &mut f32, block: &mut [f32]) {
    for x in block {
        *phase = if *phase >= 1.0 {
            0.0
        } else {
            *phase + 1.0 / 4_096.0
        };
        svf.set(Hz::new(200.0 + 4_000.0 * *phase), 0.707);
        *x = svf.tick(*x);
    }
}

/// Bloom's channel strip (`tools/bitdepth-daw/src/channel_strip.rs`,
/// `Strip::process`): six bells on each side, then one feed-forward
/// compressor keyed by the louder side. The block is both sides; the
/// count is per stereo frame.
fn strip() -> Process {
    const BANDS: [f32; 6] = [60.0, 150.0, 400.0, 1_000.0, 3_000.0, 8_000.0];
    const GAINS: [f32; 6] = [3.0, -2.0, 1.5, -4.0, 2.5, 6.0];
    let bands: [Band; 6] = std::array::from_fn(|i| Band::Bell {
        frequency: hz(BANDS[i]),
        q: 1.0,
        gain: db(GAINS[i]),
    });
    let mut eq = [MinimumPhase::new(&bands), MinimumPhase::new(&bands)];
    let mut compressor = Compressor::new(
        GainComputer {
            threshold_db: -18.0,
            ratio: 3.0,
            knee_db: 3.0,
        },
        Topology::FeedForward,
    );
    compressor.set_attack(ms(10.0));
    compressor.set_release(ms(120.0));
    for side in &mut eq {
        side.prepare(RATE);
    }
    compressor.prepare(RATE);
    Box::new(move |block| {
        for x in block {
            let l = eq[0].tick(*x);
            let r = eq[1].tick(-*x);
            let gain = compressor.tick_keyed(1.0, l.abs().max(r.abs()));
            *x = l * gain + r * gain;
        }
    })
}

/// Bloom's main limiter (`MainLimiter::process`): a true-peak limiter a
/// side at −1 dBTP, 1 ms lookahead, 100 ms release, both sides taking
/// the smaller gain. The input is raised 12 dB so the ceiling is met.
fn main_limiter() -> Process {
    let side = || {
        let mut l = Limiter::new(Peaks::True, db(-1.0));
        l.set_lookahead(ms(1.0));
        l.set_release(ms(100.0));
        l.prepare(RATE);
        l
    };
    let (mut a, mut b) = (side(), side());
    Box::new(move |block| {
        for x in block {
            let l = a.tick(*x * 4.0);
            let r = b.tick(*x * -3.0);
            let (ga, gb) = (a.gain(), b.gain());
            let g = ga.min(gb);
            let l = if ga > 0.0 { l * (g / ga).min(1.0) } else { 0.0 };
            let r = if gb > 0.0 { r * (g / gb).min(1.0) } else { 0.0 };
            *x = l + r;
        }
    })
}

/// A delay line as the delay, reverb and chorus plugins read it: a
/// write, a cubic read at a gliding fractional delay, an integer tap.
fn delay_line() -> Process {
    let mut line = DelayLine::new();
    line.allocate(48_000);
    let mut phase = 0.0f32;
    Box::new(move |block| {
        for x in block {
            phase = if phase >= 1.0 {
                0.0
            } else {
                phase + 1.0 / 8_192.0
            };
            line.write(*x);
            let wet = line.read_cubic(9_600.5 + 480.0 * phase) + line.read_int(4_801);
            line.advance();
            *x = wet;
        }
    })
}

const STAGES: &[Entry] = &[
    Entry {
        id: "biquad",
        what: "Biquad lowpass, 1 kHz",
        block: BLOCK,
        build: || {
            stage(Biquad::new(FilterSpec::Lowpass {
                frequency: Hz::new(1_000.0),
                q: 0.707,
            }))
        },
    },
    Entry {
        id: "svf",
        what: "Svf (ZDF), 1 kHz",
        block: BLOCK,
        build: || stage(Svf::new(hz(1_000.0), 0.707)),
    },
    Entry {
        id: "svf-swept",
        what: "Svf (ZDF) retuned every sample, 200 Hz to 4.2 kHz (a setter in the hot loop)",
        block: BLOCK,
        build: || {
            let mut svf = Svf::new(hz(1_000.0), 0.707);
            svf.prepare(RATE);
            let mut phase = 0.0f32;
            Box::new(move |b| svf_swept(&mut svf, &mut phase, b))
        },
    },
    Entry {
        id: "oversampled2x",
        what: "Oversampled2x::front around nothing (the half-band pair)",
        block: BLOCK,
        build: || stage(Oversampled2x::front(Wire)),
    },
    Entry {
        id: "oversampled4x",
        what: "Oversampled2x::front(nested(..)) around nothing",
        block: BLOCK,
        build: || stage(Oversampled2x::front(Oversampled2x::nested(Wire))),
    },
    Entry {
        id: "oversampled8x",
        what: "Oversampled::linear(.., 8) around nothing (three half-band pairs)",
        block: BLOCK,
        build: || stage(Oversampled::linear(Wire, 8)),
    },
    Entry {
        id: "oversampled16x",
        what: "Oversampled::linear(.., 16) around nothing (four half-band pairs)",
        block: BLOCK,
        build: || stage(Oversampled::linear(Wire, 16)),
    },
    Entry {
        id: "fft-complex-1024",
        what: "Fft<f32> complex 1024, forward and inverse, the _with path (per point)",
        block: 1024,
        build: || {
            let fft = Fft::<f32>::new(1024);
            let mut scratch = fft.scratch();
            let mut data = vec![Complex::default(); 1024];
            Box::new(move |b| {
                for (z, &x) in data.iter_mut().zip(b.iter()) {
                    *z = Complex::new(x, 0.0);
                }
                fft.forward_with(&mut data, &mut scratch);
                fft.inverse_with(&mut data, &mut scratch);
                for (x, z) in b.iter_mut().zip(&data) {
                    *x = z.re * (1.0 / 1024.0);
                }
            })
        },
    },
    Entry {
        id: "fft-real-4096",
        what: "Fft<f32> real 4096, forward and inverse, the _with path (per point)",
        block: 4096,
        build: || {
            let fft = Fft::<f32>::new(4096);
            let mut scratch = fft.scratch();
            let mut bins = vec![Complex::default(); fft.real_bins()];
            Box::new(move |b| {
                fft.forward_real_with(b, &mut bins, &mut scratch);
                fft.inverse_real_with(&mut bins, b, &mut scratch);
            })
        },
    },
    Entry {
        id: "convolver-1k",
        what: "Convolver::uniform, 1024 taps, B=256 (a cabinet)",
        block: BLOCK,
        build: || convolver(1_024, 256, Head::Partitioned),
    },
    Entry {
        id: "convolver-16k",
        what: "Convolver::uniform, 16384 taps, B=256 (a room)",
        block: BLOCK,
        build: || convolver(16_384, 256, Head::Partitioned),
    },
    Entry {
        id: "convolver-1k-direct",
        what: "Convolver::uniform, 1024 taps, B=64, direct head (zero latency)",
        block: BLOCK,
        build: || convolver(1_024, 64, Head::Direct),
    },
    Entry {
        id: "convolver-96k",
        what: "Convolver::uniform, 96000 taps, B=256 (two seconds of hall)",
        block: BLOCK,
        build: || convolver(96_000, 256, Head::Partitioned),
    },
    Entry {
        id: "triode",
        what: "Triode stage (Koren 12AX7, first-order ADAA)",
        block: BLOCK,
        build: || stage(Triode::new()),
    },
    Entry {
        id: "diode-clipper-newton",
        what: "DiodeClipper (WDF), Newton",
        block: BLOCK,
        build: || stage(diode_clipper(PairSolver::default())),
    },
    Entry {
        id: "diode-clipper-omega",
        what: "DiodeClipper (WDF), Wright omega",
        block: BLOCK,
        build: || stage(diode_clipper(PairSolver::WrightOmega)),
    },
    Entry {
        id: "amp-chain",
        what: "A plugin-sized amp: highpass, two triodes at 2x, tone stack, 1024-tap cabinet",
        block: BLOCK,
        build: || {
            let ir = ImpulseResponse::mono(&noise(1_024));
            stage(Serial((
                Biquad::new(FilterSpec::Highpass {
                    frequency: Hz::new(80.0),
                    q: 0.707,
                }),
                Oversampled2x::front(Serial((Triode::new(), Triode::new()))),
                tone_stack(),
                Convolver::uniform(&ir, 256, Head::Partitioned),
            )))
        },
    },
    Entry {
        id: "tape",
        what: "Chowdhury tape (TC-260, 7.5 ips): record side 15x, flutter, play head",
        block: BLOCK,
        build: || stage(Chowdhury::new(Machine::TC260)),
    },
    Entry {
        id: "boss-ds1",
        what: "Circuit<Dk> Boss DS-1 (NJM2904), the whole netlist",
        block: BLOCK,
        build: || driven(topologies::boss_ds1()),
    },
    Entry {
        id: "mxr-phase90",
        what: "Circuit<Dk> MXR Phase 90 (LM741) at 3.4 V gates, the whole netlist",
        block: BLOCK,
        build: || driven(topologies::mxr_phase90(3.4)),
    },
    Entry {
        id: "wavenet",
        what: "WaveNet, Neural Amp Modeler's standard size (16 + 8 channels, 2 x 10 layers)",
        block: BLOCK,
        build: wavenet,
    },
    Entry {
        id: "moog-904a",
        what: "Circuit<Dk> Moog 904-A ladder core (k = 3), the whole netlist",
        block: BLOCK,
        build: || driven(topologies::moog_ladder_904a(3.0)),
    },
    Entry {
        id: "strip",
        what: "Bloom's channel strip: 6 bells a side, one keyed compressor (per stereo frame)",
        block: BLOCK,
        build: strip,
    },
    Entry {
        id: "main-limiter",
        what: "Bloom's main limiter: true peak, 1 ms lookahead, both sides (per stereo frame)",
        block: BLOCK,
        build: main_limiter,
    },
    Entry {
        id: "eq-6-bells",
        what: "MinimumPhase EQ, six bells (one side of a strip)",
        block: BLOCK,
        build: || {
            let bands: [Band; 6] = std::array::from_fn(|i| Band::Bell {
                frequency: hz(60.0 * 2.7f32.powi(i as i32)),
                q: 1.0,
                gain: db(3.0),
            });
            stage(MinimumPhase::new(&bands))
        },
    },
    Entry {
        id: "eq-6-bells-silent",
        what: "MinimumPhase EQ, six bells, on silence (state at rest: the flushed path)",
        block: BLOCK,
        build: || {
            let bands: [Band; 6] = std::array::from_fn(|i| Band::Bell {
                frequency: hz(60.0 * 2.7f32.powi(i as i32)),
                q: 1.0,
                gain: db(3.0),
            });
            let mut eq = MinimumPhase::new(&bands);
            eq.prepare(RATE);
            Box::new(move |block| {
                block.fill(0.0);
                eq.process(block);
            })
        },
    },
    Entry {
        id: "compressor",
        what: "Compressor, feed-forward, -20 dB 4:1, soft knee",
        block: BLOCK,
        build: || {
            stage(Compressor::new(
                GainComputer {
                    threshold_db: -20.0,
                    ratio: 4.0,
                    knee_db: 6.0,
                },
                Topology::FeedForward,
            ))
        },
    },
    Entry {
        id: "limiter-sample-peak",
        what: "Limiter, sample peak, -12 dB ceiling (the hold, release and ramp alone)",
        block: BLOCK,
        build: || stage(Limiter::new(Peaks::Sample, db(-12.0))),
    },
    Entry {
        id: "lr4-pair",
        what: "LinkwitzRiley4 lowpass and highpass at 800 Hz, summed (one split)",
        block: BLOCK,
        build: || {
            let mut low = LinkwitzRiley4::lowpass(hz(800.0));
            let mut high = LinkwitzRiley4::highpass(hz(800.0));
            low.prepare(RATE);
            high.prepare(RATE);
            Box::new(move |block| {
                for x in block {
                    *x = low.tick(*x) + high.tick(*x);
                }
            })
        },
    },
    Entry {
        id: "delay-line",
        what: "DelayLine: write, read_cubic at a gliding delay, read_int",
        block: BLOCK,
        build: delay_line,
    },
    Entry {
        id: "envelope",
        what: "EnvelopeFollower (5 ms, 80 ms, slow release 600 ms) on the rectified input",
        block: BLOCK,
        build: || {
            let mut follower = EnvelopeFollower::new(EnvelopeTimes {
                attack_ms: 5.0,
                release_ms: 80.0,
                slow_release_ms: Some(600.0),
            });
            follower.prepare(RATE);
            Box::new(move |block| {
                for x in block {
                    *x = follower.tick(x.abs());
                }
            })
        },
    },
    Entry {
        id: "lag",
        what: "Lag, 50 ms both ways (a smoothed parameter)",
        block: BLOCK,
        build: || stage(Lag::new(ms(50.0), ms(50.0))),
    },
    Entry {
        id: "slew",
        what: "Slew, 120 V/s both ways",
        block: BLOCK,
        build: || stage(Slew::new(120.0, 120.0)),
    },
    Entry {
        id: "hysteresis",
        what: "Hysteresis",
        block: BLOCK,
        build: || stage(Hysteresis::new(2.2, 0.5)),
    },
    Entry {
        id: "smooth-sat",
        what: "SmoothSat at drive 4 (pre-emphasis, shaper, de-emphasis, DC)",
        block: BLOCK,
        build: || {
            let mut sat = SmoothSat::new();
            sat.set_drive(4.0);
            stage(sat)
        },
    },
    Entry {
        id: "nonlinear-rc",
        what: "NonlinearRc diode clipper (Newton per sample)",
        block: BLOCK,
        build: || {
            stage(NonlinearRc::diode_clipper(&RcClipperConfig {
                tau_ms: 0.35,
                threshold: 0.5,
                hardness: 2.0,
            }))
        },
    },
    Entry {
        id: "triode-coupled",
        what: "Coupler into a Triode (a coupled gain stage, as the amp plugins chain them)",
        block: BLOCK,
        build: || stage(Serial((Coupler::new(hz(30.0)), Triode::new()))),
    },
    Entry {
        id: "one-pole",
        what: "OnePole lowpass, 5 kHz",
        block: BLOCK,
        build: || stage(OnePole::lowpass(hz(5_000.0))),
    },
    Entry {
        id: "delay-allpass",
        what: "DelayAllpass (a reverb's diffuser), 7 ms, g = 0.6",
        block: BLOCK,
        build: || stage(DelayAllpass::new(ms(20.0), ms(7.0), 0.6)),
    },
    Entry {
        id: "noise",
        what: "Xorshift32 white noise added to the input",
        block: BLOCK,
        build: || {
            let mut rng = Xorshift32::new(7);
            Box::new(move |block| {
                for x in block {
                    *x += rng.next_bipolar();
                }
            })
        },
    },
    Entry {
        id: "tone-stack",
        what: "PassiveToneStack at noon",
        block: BLOCK,
        build: || stage(tone_stack()),
    },
    Entry {
        id: "push-pull",
        what: "PushPull (EL34 pair), driven 40 dB up",
        block: BLOCK,
        build: || {
            let mut pair = PushPull::new();
            pair.set_pentode(PentodePair::EL34);
            pair.prepare(RATE);
            Box::new(move |block| {
                for x in block {
                    *x = pair.tick(100.0 * *x);
                }
            })
        },
    },
    Entry {
        id: "fdn",
        what: "Fdn, 8 lines, Householder, T60 2 s",
        block: BLOCK,
        build: || {
            let mut fdn = Fdn::new(Mixing::Householder);
            fdn.set_decay(seconds(2.0));
            stage(fdn)
        },
    },
    Entry {
        id: "osc-saw",
        what: "Osc saw (polyBLEP), 220 Hz",
        block: BLOCK,
        build: || {
            let mut osc = Osc::new(Waveform::Saw);
            osc.prepare(RATE);
            osc.set_frequency(hz(220.0));
            Box::new(move |block| osc.process(block))
        },
    },
    Entry {
        id: "adsr",
        what: "Adsr, gate held (attack, decay, sustain)",
        block: BLOCK,
        build: || {
            let mut adsr = Adsr::new();
            adsr.prepare(RATE);
            adsr.set(&AdsrConfig {
                attack_ms: 2.0,
                decay_ms: 50.0,
                sustain: 0.7,
                release_ms: 100.0,
            });
            adsr.gate_on();
            Box::new(move |block| adsr.process(block))
        },
    },
];

/// Run `samples` samples (a multiple of the entry's block) of noise
/// through it; the result only keeps the work observable.
fn drive(entry: &Entry, process: &mut Process, input: &[f32], samples: usize) -> f32 {
    let mut buf = vec![0.0f32; entry.block];
    let (mut acc, mut at) = (0.0f32, 0);
    for _ in 0..samples / entry.block {
        buf.copy_from_slice(&input[at..at + entry.block]);
        process(black_box(&mut buf));
        acc += buf[0] + buf[entry.block - 1];
        at = (at + entry.block) % input.len();
    }
    black_box(acc)
}

/// Each block of `samples` timed alone: the median and the worst, ns a
/// sample of the block (the worst is the block a partitioned convolver
/// runs its transforms in, a block-rate stage's step).
fn worst(entry: &Entry, input: &[f32], samples: usize) -> (f64, f64) {
    let mut process = (entry.build)();
    let mut buf = vec![0.0f32; entry.block];
    let mut times = Vec::with_capacity(samples / entry.block);
    let mut at = 0;
    for _ in 0..samples / entry.block {
        buf.copy_from_slice(&input[at..at + entry.block]);
        let t = Instant::now();
        process(black_box(&mut buf));
        times.push(t.elapsed().as_secs_f64() * 1e9 / entry.block as f64);
        at = (at + entry.block) % input.len();
    }
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

/// Run for `seconds`; the measured ns/sample.
fn run_for(entry: &Entry, seconds: f64, input: &[f32]) -> f64 {
    let mut process = (entry.build)();
    let chunk = NOISE.max(entry.block);
    drive(entry, &mut process, input, chunk); // warm
    let (t0, mut samples) = (Instant::now(), 0usize);
    while t0.elapsed() < Duration::from_secs_f64(seconds) {
        drive(entry, &mut process, input, chunk);
        samples += chunk;
    }
    t0.elapsed().as_secs_f64() / samples as f64 * 1e9
}

const USAGE: &str =
    "usage: stages list | level | count ID SAMPLES | worst ID SAMPLES | run ID SECONDS | --bench";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let find = |id: &str| STAGES.iter().find(|e| e.id == id);
    let input = noise(NOISE);
    match args.as_slice() {
        // The instruction level the stages that take one run at here
        // (`stave_simd::Level`): what an instruction count counts.
        ["level"] => println!(
            "{}",
            if stave_simd::Level::detect().is_wide() {
                "x86-64-v3"
            } else {
                "baseline"
            }
        ),
        ["list"] => {
            for e in STAGES {
                println!("{}\t{}\t{}", e.id, e.block, e.what);
            }
        }
        ["count", id, samples] => {
            let (Some(entry), Ok(samples)) = (find(id), samples.parse::<usize>()) else {
                eprintln!("stages: no stage {id} (see `stages list`), or {samples} is not a count");
                return ExitCode::from(2);
            };
            if samples % entry.block != 0 {
                eprintln!(
                    "stages: {samples} is not a multiple of {id}'s block ({})",
                    entry.block
                );
                return ExitCode::from(2);
            }
            let mut process = (entry.build)();
            drive(entry, &mut process, &input, samples);
        }
        ["worst", id, samples] => {
            let (Some(entry), Ok(samples)) = (find(id), samples.parse::<usize>()) else {
                eprintln!("stages: no stage {id} (see `stages list`), or {samples} is not a count");
                return ExitCode::from(2);
            };
            let (median, worst) = worst(entry, &input, samples.max(entry.block));
            println!("{id}\t{median:.2}\t{worst:.2}");
        }
        ["run", id, seconds] => {
            let (Some(entry), Ok(seconds)) = (find(id), seconds.parse::<f64>()) else {
                eprintln!("stages: no stage {id} (see `stages list`), or {seconds} is not seconds");
                return ExitCode::from(2);
            };
            println!("{id}: {:.2} ns/sample", run_for(entry, seconds, &input));
        }
        // `cargo bench` passes --bench (and maybe a filter after it).
        ["--bench", filter @ ..] => {
            for e in STAGES.iter().filter(|e| {
                filter
                    .iter()
                    .all(|f| f.starts_with('-') || e.id.contains(f))
            }) {
                println!(
                    "  {:<22} {:>8.2} ns/sample  {}",
                    e.id,
                    run_for(e, 0.5, &input),
                    e.what
                );
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
