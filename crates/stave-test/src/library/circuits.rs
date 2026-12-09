//! The circuits: hand topologies, devices, and every deck on `Circuit<Dk>`.

use stave_dsp::circuit::methods::dk::Dk;
use stave_dsp::circuit::Circuit;
use stave_dsp::units::{db, hz, seconds};

use super::{plain, stage, Entry, Measure};
use crate::solver_fuzz::DECKS;

pub(super) fn circuits(out: &mut Vec<Entry>) {
    use stave_dsp::{
        CommonCathode, CommonCathodeConfig, Dempwolf, DiodeClipper, DiodeClipperConfig,
        OpAmpClipper, OpAmpClipperConfig, PairSolver, PassiveToneControlPositions,
        PassiveToneStack, PassiveToneStackComponents, PowerSupply, PowerSupplyConfig, PushPull,
        Shockley,
    };
    const F: &str = "circuits";
    for (solver, label) in PairSolver::ALL.into_iter().zip(PairSolver::NAMES) {
        out.push(
            stage(
                F,
                &format!("DiodeClipper ({label})"),
                Measure::Response,
                move || {
                    DiodeClipper::new(DiodeClipperConfig {
                        input_ohms: 2.2e3,
                        capacitor_farads: 10e-9,
                        diode: Shockley::N4148,
                        solver,
                    })
                },
            )
            .drive(0.0, 0.01, 4.0),
        );
    }
    out.push(stage(F, "OpAmpClipper (TS808)", Measure::Response, || {
        OpAmpClipper::new(OpAmpClipperConfig::TS808)
    }));
    out.push(
        stage(F, "CommonCathode (Dempwolf)", Measure::Response, || {
            CommonCathode::new(CommonCathodeConfig {
                tube: Dempwolf::RSD_1,
                source_ohms: 33e3,
                supply_volts: 300.0,
                plate_load_ohms: 100e3,
                cathode_ohms: 1.5e3,
                bypass_farads: 22e-6,
                newton: Default::default(),
            })
        })
        .drive(0.0, 0.01, 8.0)
        .bound(1e3),
    );
    out.push(
        stage(F, "PowerSupply (silicon, choke)", Measure::Level, || {
            PowerSupply::new(PowerSupplyConfig::SILICON_CHOKE)
        })
        .drive(0.05, 0.001, 0.04)
        .bound(1e4),
    );
    out.push(stage(F, "PushPull (EL34)", Measure::Response, || {
        let mut p = PushPull::new();
        p.set_pentode(stave_dsp::circuit::topologies::push_pull::PentodePair::EL34);
        p.set_drive(db(18.0));
        p
    }));
    out.push(stage(F, "PassiveToneStack", Measure::Response, || {
        let mut s = PassiveToneStack::new(PassiveToneStackComponents {
            treble_capacitance_farads: 250e-12,
            bass_capacitance_farads: 100e-9,
            midrange_capacitance_farads: 47e-9,
            treble_potentiometer_ohms: 250e3,
            bass_potentiometer_ohms: 1e6,
            midrange_potentiometer_ohms: 25e3,
            slope_resistance_ohms: 100e3,
        });
        s.set_controls(PassiveToneControlPositions::new(0.5, 0.5, 0.5));
        s
    }));
    out.push(stage(
        F,
        "Triode (behavioural)",
        Measure::Response,
        stave_dsp::Triode::new,
    ));
    out.push(stage(F, "Coupler (20 Hz)", Measure::Response, || {
        stave_dsp::Coupler::new(hz(20.0))
    }));
    {
        use stave_dsp::circuit::devices::bbd::{Chip, Filter, HoltersParker};
        use stave_dsp::circuit::devices::compander::{self, Compander, Mode};
        use stave_dsp::circuit::devices::converter::{self, Converter};
        use stave_dsp::circuit::devices::photocell::Najnudel;
        use stave_dsp::circuit::topologies::bucket_brigade::BucketBrigade;
        use stave_dsp::circuit::topologies::opto_compressor::OptoCompressor;
        use stave_dsp::primitives::fixed::Overflow;
        out.push(stage(
            F,
            "HoltersParker (MN3007, Juno-60)",
            Measure::Response,
            || {
                let mut l =
                    HoltersParker::new(Chip::MN3007, Filter::JUNO_60_INPUT, Filter::JUNO_60_OUTPUT);
                l.set_clock(hz(40_000.0));
                l
            },
        ));
        // The NE570's output swing (±6.5 V about its operating point on
        // 15 V): a hot onset after silence, with the compressor's gain at
        // its 80 dB maximum, opens its loop and rides the rail until the
        // rectifier catches up; the compandored line ends in the
        // expander's amplifier, so it is held to the same swing.
        let swing = compander::Chip::NE570.swing.get() as f32;
        out.push(
            stage(
                F,
                "BucketBrigade (MN3007, NE570)",
                Measure::Response,
                || {
                    let mut l = BucketBrigade::new(Chip::MN3007);
                    l.set_clock(hz(40_000.0));
                    l
                },
            )
            .bound(swing),
        );
        out.push(
            stage(F, "Compander (NE570)", Measure::Response, || {
                Compander::new(compander::Chip::NE570, Mode::Compress)
            })
            .bound(swing),
        );
        out.push(
            stage(F, "OptoCompressor (VTL5C3)", Measure::Level, || {
                OptoCompressor::new(Najnudel::VTL5C3)
            })
            .drive(0.0, 0.1, 10.0),
        );
        out.push(stage(F, "Converter (SP-1200)", Measure::Response, || {
            Converter::new(converter::Machine::SP1200)
        }));
        out.push(stage(
            F,
            "Digital delay (SP-1200 word)",
            Measure::Energy,
            || {
                let mut d = converter::Delay::new(
                    converter::Machine::SP1200,
                    seconds(0.5),
                    Overflow::Saturate,
                    8,
                );
                d.set_delay(seconds(0.3));
                d.set_feedback(0.6);
                d
            },
        ));
    }
    // The decks whose solve is costliest (many transistors, a ladder).
    const HEAVY: [&str; 4] = [
        "Moog 904-A",
        "MXR Phase 90",
        "transistor ladder",
        "diode ladder",
    ];
    for (i, deck) in DECKS.iter().enumerate() {
        let drive = |e: Entry| {
            e.drive(
                deck.bias as f32,
                0.01 * deck.volts as f32,
                deck.volts as f32,
            )
            .bound(1e4)
        };
        let dk = drive(Entry::new(
            F,
            format!("Circuit<Dk> {}", deck.name),
            Measure::Response,
            move || {
                let d = &DECKS[i];
                let mut c = Circuit::<Dk>::new(&(d.netlist)([0.5; 3])).unwrap();
                c.drive(d.source).unwrap();
                plain(c)
            },
        ));
        out.push(if HEAVY.contains(&deck.name) {
            dk.heavy()
        } else {
            dk
        });
    }
}
