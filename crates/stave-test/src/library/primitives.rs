//! Primitives: filters, shapers, delays, resonators, convolution, generators.

use stave_dsp::units::{db, hz, ms, seconds};
use stave_dsp::units::{Db, Hz};

use super::{stage, Entry, Measure};

pub(super) fn primitives(out: &mut Vec<Entry>) {
    use stave_dsp::primitives::control::drift::{OrnsteinUhlenbeck, Wiener};
    use stave_dsp::primitives::filters::formant::{Formant, Formants, Resonator, Speaker, Vowel};
    use stave_dsp::primitives::filters::hilbert::Hilbert;
    use stave_dsp::primitives::filters::korg35::Korg35;
    use stave_dsp::primitives::filters::ladder::{Huovilainen, Stinchcombe};
    use stave_dsp::primitives::filters::sallen_key::SallenKey;
    use stave_dsp::primitives::quantise::{Dither, Quantiser};
    use stave_dsp::primitives::resonators::{Bank, Comb as Resonant, KarplusStrong, Mode};
    use stave_dsp::primitives::spectral::{Fir, Head, Passband, Stft, Window};
    use stave_dsp::primitives::time::delay::Delay;
    use stave_dsp::primitives::time::interpolators::{Lagrange3, Sinc, Thiran};
    use stave_dsp::units::SampleRate;
    use stave_dsp::{
        Adsr, AdsrConfig, Allpass1, Biquad, Comb, Convolver, Crossover3, CurveStage, DcBlocker,
        DelayAllpass, EnvelopeFollower, EnvelopeTimes, FilterSpec, Hysteresis, ImpulseResponse,
        Lag, Lfo, LinkwitzRiley4, ModLfo, NonlinearRc, OnePole, Osc, Oversampled, RandomWalk,
        RcClipperConfig, Slew, SmoothSat, SubOctave, Svf, Waveform, Wavetable,
    };
    const F: &str = "primitives";
    use Measure::{Energy, Generator, Level, Random, Response};
    out.push(stage(F, "Biquad (peak)", Response, || {
        Biquad::new(FilterSpec::Peak {
            frequency: Hz::new(1_000.0),
            gain: Db::new(6.0),
            q: 1.0,
        })
    }));
    out.push(stage(F, "Allpass1", Response, || Allpass1::new(hz(700.0))));
    out.push(stage(F, "OnePole (lowpass)", Response, || {
        OnePole::lowpass(hz(2_000.0))
    }));
    out.push(stage(F, "DcBlocker", Response, || DcBlocker::new(hz(10.0))));
    out.push(stage(F, "Svf", Response, || Svf::new(hz(1_000.0), 0.707)));
    out.push(stage(F, "LinkwitzRiley4 (lowpass)", Response, || {
        LinkwitzRiley4::lowpass(hz(2_000.0))
    }));
    out.push(stage(F, "Crossover3 (150 Hz, 2 kHz)", Response, || {
        Crossover3::new(hz(150.0), hz(2_000.0))
    }));
    out.push(stage(F, "Hilbert", Response, Hilbert::default));
    out.push(stage(F, "Ladder (Huovilainen)", Response, || {
        Huovilainen::new(hz(1_000.0), 0.5)
    }));
    out.push(stage(F, "Ladder (Stinchcombe)", Response, || {
        Stinchcombe::new(hz(1_000.0), 0.5)
    }));
    out.push(stage(F, "SallenKey", Response, || {
        SallenKey::new(hz(1_000.0), 0.5)
    }));
    out.push(stage(F, "Korg35", Response, || {
        Korg35::new(hz(1_000.0), 0.5)
    }));
    out.push(stage(F, "Formants (aa, man)", Response, || {
        Formants::new(Vowel::Aa.formants(Speaker::Man))
    }));
    out.push(stage(F, "Resonator (formant)", Response, || {
        Resonator::new(Formant {
            centre: hz(800.0),
            bandwidth: hz(80.0),
        })
    }));
    out.push(stage(F, "CurveStage (tanh)", Response, || {
        CurveStage::from_fn(-4.0, 4.0, 0.0, f64::tanh)
    }));
    out.push(stage(F, "SmoothSat", Response, SmoothSat::new));
    out.push(stage(F, "Hysteresis", Response, || {
        Hysteresis::new(2.2, 0.5)
    }));
    out.push(stage(F, "Slew", Response, || Slew::new(120.0, 120.0)));
    out.push(stage(F, "NonlinearRc (diode)", Response, || {
        NonlinearRc::diode_clipper(&RcClipperConfig {
            tau_ms: 0.35,
            threshold: 0.5,
            hardness: 2.0,
        })
    }));
    out.push(stage(
        F,
        "Oversampled 4x (SmoothSat, linear)",
        Response,
        || Oversampled::linear(SmoothSat::new(), 4),
    ));
    out.push(stage(
        F,
        "Oversampled 2x (SmoothSat, minimum)",
        Response,
        || Oversampled::minimum(SmoothSat::new(), 2),
    ));
    out.push(stage(F, "Quantiser (16-bit TPDF)", Response, || {
        Quantiser::new(16).with_dither(Dither::Triangular, 1)
    }));
    out.push(stage(F, "Delay<Lagrange3> (7.3 ms)", Response, || {
        Delay::<Lagrange3>::new(ms(20.0), ms(7.3))
    }));
    out.push(stage(F, "Delay<Sinc<16>> (7.3 ms)", Response, || {
        Delay::<Sinc<16>>::new(ms(20.0), ms(7.3))
    }));
    out.push(stage(F, "Comb (feedback)", Energy, || {
        Comb::new(ms(50.0), ms(12.3), 0.6)
    }));
    out.push(stage(F, "DelayAllpass", Energy, || {
        DelayAllpass::new(ms(50.0), ms(12.3), 0.6)
    }));
    out.push(stage(F, "Comb resonator", Energy, || {
        Resonant::<Lagrange3>::new(hz(40.0), hz(110.0), seconds(2.0))
    }));
    out.push(stage(F, "KarplusStrong", Energy, || {
        KarplusStrong::<Thiran>::new(hz(40.0), hz(110.0))
    }));
    out.push(stage(F, "Bank (16 modes)", Energy, || {
        let modes: Vec<Mode> = (1..=16)
            .map(|k| Mode {
                frequency: hz(110.0 * k as f32),
                decay: seconds(1.0),
                gain: 0.5,
            })
            .collect();
        Bank::new(&modes)
    }));
    out.push(stage(
        F,
        "Convolver (decaying noise, uniform)",
        Response,
        || {
            let ir: Vec<f32> = (0..4_800u64)
                .map(|n| {
                    let u = (stave_dsp::primitives::random::splitmix64(n) >> 40) as f32
                        / (1u32 << 24) as f32;
                    (u - 0.5) * (-(n as f32) / 800.0).exp()
                })
                .collect();
            // Recorded at 48 kHz: the convolver resamples it to its rate.
            let ir = ImpulseResponse::mono(&ir).recorded_at(SampleRate::new(48_000.0));
            Convolver::uniform(&ir, 64, Head::Direct)
        },
    ));
    out.push(stage(
        F,
        "Convolver (damped 1 kHz resonance, non-uniform)",
        Response,
        || {
            let ir: Vec<f32> = (0..9_600)
                .map(|n| {
                    let t = n as f32 / 48_000.0;
                    (std::f32::consts::TAU * 1_000.0 * t).cos() * (-t / 0.02).exp() * 0.05
                })
                .collect();
            let ir = ImpulseResponse::mono(&ir).recorded_at(SampleRate::new(48_000.0));
            Convolver::non_uniform(&ir, 64, 1_024, Head::Direct)
        },
    ));
    out.push(stage(F, "Fir (Kaiser lowpass)", Response, || {
        // Designed for 48 kHz (a 4.8 kHz cutoff), resampled at prepare.
        let fir = Fir::kaiser(Passband::Lowpass { cutoff: 0.1 }, db(80.0), 0.04);
        Convolver::uniform(
            &fir.impulse_response()
                .recorded_at(SampleRate::new(48_000.0)),
            64,
            Head::Direct,
        )
    }));
    out.push(stage(F, "Stft (1024/256 Hann, identity)", Response, || {
        Stft::new(
            1_024,
            256,
            Window::Hann,
            |_: &mut [stave_dsp::primitives::spectral::Complex<f32>]| {},
        )
        .unwrap()
    }));
    out.push(stage(F, "EnvelopeFollower", Level, || {
        EnvelopeFollower::new(EnvelopeTimes {
            attack_ms: 1.0,
            release_ms: 50.0,
            slow_release_ms: None,
        })
    }));
    out.push(stage(F, "Lag", Response, || Lag::new(ms(50.0), ms(50.0))));
    out.push(stage(F, "SubOctave", Level, SubOctave::new));
    for (name, wave) in [
        ("Osc (sine)", Waveform::Sine),
        ("Osc (saw, polyBLEP)", Waveform::Saw),
        ("Osc (triangle)", Waveform::Triangle),
    ] {
        out.push(
            stage(F, name, Generator, move || {
                let mut o = Osc::new(wave);
                o.set_frequency(hz(220.0));
                o
            })
            .drive(0.0, 0.0, 0.0),
        );
    }
    out.push(
        stage(F, "Osc (saw, minBLEP)", Generator, || {
            let mut o = Osc::min_blep(Waveform::Saw);
            o.set_frequency(hz(220.0));
            o
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(
        stage(F, "Osc (saw, hard sync)", Generator, || {
            let mut o = Osc::new(Waveform::Saw);
            o.set_frequency(hz(370.0));
            o.set_sync(Some(hz(220.0)));
            o
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(
        stage(F, "Wavetable (saw)", Generator, || {
            let mut t = Wavetable::new(Waveform::Saw);
            t.set_frequency(hz(220.0));
            t
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(stage(F, "Lfo (1.3 Hz)", Generator, || Lfo::new(hz(1.3))).drive(0.0, 0.0, 0.0));
    out.push(stage(F, "ModLfo", Generator, || ModLfo::new(ms(100.0), 7)).drive(0.0, 0.0, 0.0));
    out.push(
        stage(F, "RandomWalk", Random, || {
            RandomWalk::new(ms(140.0), ms(30.0), 7)
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(
        stage(F, "Adsr (held)", Generator, || {
            let mut a = Adsr::new();
            a.set(&AdsrConfig {
                attack_ms: 2.0,
                decay_ms: 50.0,
                sustain: 0.7,
                release_ms: 100.0,
            });
            a.gate_on();
            a
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(
        stage(F, "OrnsteinUhlenbeck", Random, || {
            OrnsteinUhlenbeck::new(25.0, 0.5, seconds(30.0), 1)
        })
        .drive(0.0, 0.0, 0.0),
    );
    out.push(stage(F, "Wiener", Random, || Wiener::new(1.0, 1e-4, 1e-3, 1)).drive(0.0, 0.0, 0.0));
}
