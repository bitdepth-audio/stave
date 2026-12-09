//! Effects: dynamics, crossovers, EQs, pitch, granular, reverbs.

use stave_dsp::units::{db, hz, ms, seconds, semitones};

use super::{stage, Entry, Measure};

pub(super) fn effects(out: &mut Vec<Entry>) {
    use stave_dsp::effects::dynamics::{
        Compressor, GainComputer, Limiter, Multiband, Peak, Peaks, ProgramDependent, Rms,
        Sidechain, Topology,
    };
    use stave_dsp::effects::eq::{
        Band, Detector, Dynamic, DynamicBand, Dynamics, LinearPhase, MinimumPhase, Phase,
    };
    use stave_dsp::effects::granular::Granulator;
    use stave_dsp::effects::modulation::FrequencyShifter;
    use stave_dsp::effects::pitch::{PhaseVocoder, Psola, Reconstruction};
    use stave_dsp::effects::reverb::{Dattorro, Fdn, Kronecker, Mixing, Schroeder, VelvetNoise};
    use stave_dsp::primitives::filters::crossover::{Crossover, Order};
    use stave_dsp::units::Ratio;
    const F: &str = "effects";
    let curve = GainComputer {
        threshold_db: -20.0,
        ratio: 4.0,
        knee_db: 6.0,
    };
    out.push(stage(F, "Peak detector", Measure::Level, || {
        Peak::new(ms(5.0), ms(50.0))
    }));
    out.push(stage(F, "Rms detector", Measure::Level, || {
        Rms::new(ms(10.0))
    }));
    out.push(stage(
        F,
        "ProgramDependent detector",
        Measure::Level,
        || ProgramDependent::new(ms(1.0), ms(50.0), ms(1_000.0), ms(500.0)),
    ));
    out.push(stage(F, "Sidechain (HP + LP)", Measure::Response, || {
        Sidechain::new(Some(hz(100.0)), Some(hz(8_000.0)))
    }));
    out.push(stage(
        F,
        "Compressor (feed-forward)",
        Measure::Response,
        move || Compressor::new(curve, Topology::FeedForward),
    ));
    out.push(stage(
        F,
        "Compressor (feedback)",
        Measure::Response,
        move || Compressor::new(curve, Topology::Feedback),
    ));
    out.push(stage(F, "Limiter (true peak)", Measure::Response, || {
        Limiter::new(Peaks::True, db(-1.0))
    }));
    out.push(stage(F, "Limiter (sample peak)", Measure::Response, || {
        Limiter::new(Peaks::Sample, db(-1.0))
    }));
    let corners = [hz(120.0), hz(800.0), hz(5_000.0)];
    out.push(stage(
        F,
        "Crossover (LR8, 4 bands)",
        Measure::Response,
        move || Crossover::<4>::linkwitz_riley(Order::Lr8, &corners),
    ));
    out.push(stage(
        F,
        "Crossover (linear phase, 4 bands)",
        Measure::Response,
        move || Crossover::<4>::linear_phase(&corners, hz(200.0), db(80.0)),
    ));
    out.push(stage(
        F,
        "Multiband (LR8, compressors)",
        Measure::Response,
        move || {
            Multiband::new(Crossover::<4>::linkwitz_riley(Order::Lr8, &corners), |_| {
                Compressor::new(curve, Topology::FeedForward)
            })
        },
    ));
    let bands = [
        Band::LowCut {
            frequency: hz(30.0),
            q: 0.707,
        },
        Band::LowShelf {
            frequency: hz(120.0),
            gain: db(4.0),
        },
        Band::Bell {
            frequency: hz(400.0),
            gain: db(-6.0),
            q: 1.5,
        },
        Band::Bell {
            frequency: hz(3_000.0),
            gain: db(5.0),
            q: 3.0,
        },
        Band::HighShelf {
            frequency: hz(10_000.0),
            gain: db(-3.0),
        },
    ];
    out.push(stage(
        F,
        "MinimumPhase EQ (5 bands)",
        Measure::Response,
        move || MinimumPhase::new(&bands),
    ));
    out.push(stage(
        F,
        "LinearPhase EQ (5 bands)",
        Measure::Response,
        move || LinearPhase::new(&bands),
    ));
    out.push(stage(F, "Dynamic EQ", Measure::Response, move || {
        let working = Dynamics {
            threshold: db(-30.0),
            ratio: Ratio::new(4.0),
            knee: db(6.0),
            range: db(-9.0),
            attack: ms(2.0),
            release: ms(60.0),
            detector: Detector::Peak,
        };
        Dynamic::new(&[
            DynamicBand::dynamic(bands[1], Phase::Minimum, working),
            DynamicBand::dynamic(bands[2], Phase::Minimum, working),
            DynamicBand::dynamic(bands[3], Phase::Linear, working),
        ])
    }));
    for (r, name) in [
        (Reconstruction::Prusa, "PhaseVocoder +7 st (Prusa)"),
        (
            Reconstruction::LarocheDolson,
            "PhaseVocoder +7 st (Laroche-Dolson)",
        ),
    ] {
        out.push(stage(F, name, Measure::Level, move || {
            let mut pv = PhaseVocoder::new(r, semitones(12.0));
            pv.set_shift(semitones(7.0));
            pv
        }));
    }
    out.push(stage(F, "Psola +7 st", Measure::Level, || {
        let mut p = Psola::new(hz(60.0), hz(1_000.0));
        p.set_shift(semitones(7.0));
        p
    }));
    out.push(stage(F, "Granulator", Measure::Level, || {
        let mut g = Granulator::new(seconds(1.0), 16);
        g.set_density(50.0);
        g.set_size(ms(80.0));
        g.set_pitch(semitones(7.0));
        g.set_position(ms(150.0));
        g.set_spray(ms(50.0));
        g
    }));
    out.push(stage(
        F,
        "FrequencyShifter (+100 Hz)",
        Measure::Level,
        || FrequencyShifter::new(hz(100.0)),
    ));
    for (name, mixing) in [
        ("Fdn (Householder)", Mixing::Householder),
        ("Fdn (Hadamard)", Mixing::Hadamard),
    ] {
        out.push(stage(F, name, Measure::Energy, move || {
            let mut f = Fdn::new(mixing);
            f.set_decay(seconds(2.0));
            f
        }));
    }
    out.push(stage(
        F,
        "Fdn (Kronecker, modulated)",
        Measure::Energy,
        || {
            let mut f = Fdn::new(Mixing::Hadamard);
            f.set_kronecker(Kronecker::hadamard());
            f.set_angle_modulation(0.3, hz(0.5));
            f.set_decay(seconds(2.0));
            f
        },
    ));
    out.push(stage(F, "VelvetNoise", Measure::Energy, || {
        let mut v = VelvetNoise::new();
        v.set_decay(seconds(2.0));
        v
    }));
    out.push(stage(F, "Dattorro (plate)", Measure::Energy, || {
        let mut d = Dattorro::new(ms(50.0));
        d.set_t60(seconds(2.0));
        d
    }));
    out.push(stage(F, "Schroeder", Measure::Energy, || {
        let mut s = Schroeder::new();
        s.set_t60(seconds(2.0));
        s
    }));
    out.push(stage(F, "Schroeder::moorer", Measure::Energy, || {
        let mut s = Schroeder::moorer();
        s.set_t60(seconds(2.0));
        s
    }));
    out.push(stage(F, "Room (live room)", Measure::Energy, || {
        stave_dsp::effects::reverb::Room::new(stave_dsp::effects::reverb::Shoebox::LIVE_ROOM)
    }));
}
