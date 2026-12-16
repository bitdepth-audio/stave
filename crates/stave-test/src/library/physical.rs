//! Physical models: plate, springs, rotary, tape, instruments, loudspeaker and cabinet.

use stave_dsp::units::{hz, seconds};

use super::{stage, Entry, Measure};

pub(super) fn physical(out: &mut Vec<Entry>) {
    use stave_dsp::physical::plate::Plate;
    use stave_dsp::physical::rotary::{Cabinet, Directivity, Radiator, Rotor, Speed, Wall};
    use stave_dsp::physical::spring::{Chirp, Spring, Tank};
    use stave_dsp::physical::tape::{
        Chowdhury, Flutter, Formulation, Machine, Phase, Playback, Recording, Transport,
    };
    use stave_dsp::primitives::time::interpolators::Lagrange3;
    const F: &str = "physical";
    out.push(stage(
        F,
        "Plate (EMT 140, to 5 kHz)",
        Measure::Energy,
        || {
            let mut p = Plate::emt140(seconds(2.0));
            p.set_bandwidth(hz(5_000.0));
            p
        },
    ));
    out.push(stage(F, "Chirp (100 sections)", Measure::Response, || {
        Chirp::new(100, 6, 0.6)
    }));
    out.push(stage(F, "Spring", Measure::Energy, || {
        Spring::new(seconds(0.033), hz(4_000.0))
    }));
    out.push(stage(F, "Tank (3 springs)", Measure::Energy, Tank::default));
    out.push(stage(F, "Radiator (horn, tremolo)", Measure::Level, || {
        let mut h: Radiator<Lagrange3> = Radiator::new(Rotor::HORN_122H, Directivity::HORN_122H);
        h.set_walls(&[Wall::BACK_122H]);
        h.set_speed(Speed::Tremolo);
        h
    }));
    out.push(stage(
        F,
        "Cabinet (Leslie 122H, chorale)",
        Measure::Level,
        || {
            let mut c: Cabinet<Lagrange3> = Cabinet::leslie_122h();
            c.set_speed(Speed::Chorale);
            c
        },
    ));
    out.push(stage(F, "Chowdhury tape (TC-260)", Measure::Level, || {
        Chowdhury::new(Machine::TC260)
    }));
    // The record side's valid range starts at 12 times its 55 kHz bias,
    // where it holds the bias at 14 samples a cycle: 16× here, 705.6 kHz
    // and up.
    out.push(stage(
        F,
        "Recording (TC-260, 16x)",
        Measure::Response,
        || stave_dsp::Oversampled::linear(Recording::new(Machine::TC260), 16),
    ));
    out.push(stage(F, "Playback (7.5 ips)", Measure::Response, || {
        Playback::new(
            Machine::TC260.play,
            Formulation::FERRIC.thickness,
            Machine::ips(7.5),
            Phase::Linear,
        )
    }));
    out.push(stage(F, "Flutter (Akai 4000D)", Measure::Level, || {
        Flutter::new(Transport::AKAI_4000D)
    }));
    {
        // H10's instruments: a string and a membrane and a bar driven by
        // their input (a velocity, a force), a reed tube blowing itself.
        use stave_dsp::physical::bar::{Bar, Beam, Boundary, Material};
        use stave_dsp::physical::membrane::{Drumhead, Membrane};
        use stave_dsp::physical::plate::Loss;
        use stave_dsp::physical::string::Waveguide as StringGuide;
        use stave_dsp::physical::tube::{Bore, Shape, Valve, Waveguide as TubeGuide};
        out.push(stage(F, "String (110 Hz, driven)", Measure::Energy, || {
            let s: StringGuide = StringGuide::new(hz(40.0), hz(110.0));
            s
        }));
        out.push(stage(F, "Membrane (110 Hz tom)", Measure::Energy, || {
            let head = Drumhead::tuned(0.18, 0.26, hz(110.0));
            Membrane::new(
                head,
                Loss::two_point(hz(110.0), seconds(1.2), hz(2_000.0), seconds(0.3)).unwrap(),
            )
        }));
        out.push(stage(F, "Bar (880 Hz, free)", Measure::Energy, || {
            let key = Beam::tuned(Material::ALUMINIUM, 0.008, Boundary::Free, hz(880.0));
            Bar::new(
                key,
                Boundary::Free,
                Loss::two_point(hz(880.0), seconds(2.0), hz(8_000.0), seconds(0.4)).unwrap(),
            )
        }));
        out.push(
            stage(
                F,
                "Tube (clarinet, reed, blown)",
                Measure::Generator,
                || {
                    let bore = Bore {
                        length: 0.6,
                        radius: 0.0075,
                        shape: Shape::Cylinder,
                    };
                    let mut t: TubeGuide = TubeGuide::new(bore, Valve::Reed);
                    t.set_blow(0.5);
                    t.set_embouchure(0.3);
                    t
                },
            )
            .drive(0.0, 0.0, 0.0),
        );
    }
    {
        // E9 and H7: the loudspeaker, a capture's cabinet, the close mic.
        use stave_dsp::physical::cabinet::{Breakup, Captured, CloseMic, Placement, Position};
        use stave_dsp::physical::speaker::{Driver, LargeSignal, ThieleSmall};
        use stave_dsp::units::SampleRate;
        out.push(stage(
            F,
            "Driver (Jensen C12N, linear)",
            Measure::Response,
            || Driver::new(ThieleSmall::JENSEN_C12N_LR2, LargeSignal::LINEAR),
        ));
        out.push(stage(
            F,
            "Driver (Jensen C12N, large signal)",
            Measure::Response,
            || {
                let mut d = Driver::new(
                    ThieleSmall::JENSEN_C12N_LR2,
                    LargeSignal::from_limits(1.0e-3, 1.2e-3, 6e-3),
                );
                d.set_volts(20.0);
                d
            },
        ));
        out.push(stage(
            F,
            "Captured (one position)",
            Measure::Response,
            || {
                let ir: Vec<f32> = (0..4_096u64)
                    .map(|n| {
                        let u = (stave_dsp::primitives::random::splitmix64(n ^ 0xCAB) >> 40) as f32
                            / (1u32 << 24) as f32;
                        (u - 0.5) * (-(n as f32) / 600.0).exp()
                    })
                    .collect();
                let ir =
                    stave_dsp::ImpulseResponse::mono(&ir).recorded_at(SampleRate::new(48_000.0));
                Captured::new(vec![vec![Position::new(0.0, ir)]])
            },
        ));
        out.push(stage(
            F,
            "CloseMic (cardioid, 2.5 cm)",
            Measure::Response,
            || {
                CloseMic::new(
                    Driver::new(ThieleSmall::JENSEN_C12N_LR2, LargeSignal::LINEAR),
                    Placement::CLOSE,
                    Breakup::PAPER_12,
                )
            },
        ));
    }
}
