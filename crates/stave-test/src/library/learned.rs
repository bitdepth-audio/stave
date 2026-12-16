//! Learned models: NAM networks, recurrent networks under each rate policy, block models.

use stave_dsp::learned::{nam, Gru, LoadError, RatePolicy};

use super::{guarded, Entry, Measure};

fn learned_refuses_but_48k(rate: f32) -> bool {
    rate != 48_000.0
}

/// A recurrent network under `RatePolicy::Interpolated`, trained at
/// 48 kHz: half to sixteen times its rate.
fn interpolated_refuses(rate: f32) -> bool {
    !(24_000.0..=768_000.0).contains(&rate)
}

/// Weights in ±0.5 from an LCG (the datasheet's).
fn weights(n: usize) -> String {
    let mut lcg: u32 = 11;
    let w: Vec<String> = (0..n)
        .map(|_| {
            lcg = lcg.wrapping_mul(1664525).wrapping_add(1013904223);
            format!("{:.3}", (lcg >> 8) as f32 / (1u32 << 24) as f32 - 0.5)
        })
        .collect();
    format!("[{}]", w.join(","))
}

/// A NAM file with `{w}` filled by as many weights as its loader asks.
fn network(template: &str) -> nam::Network {
    let expected = match nam::parse(&template.replace("{w}", "[]")) {
        Err(LoadError::Weights { expected, .. }) => expected,
        other => panic!("{other:?}"),
    };
    nam::parse(&template.replace("{w}", &weights(expected)))
        .unwrap()
        .network
}

const WAVENET: &str = r#"{"version":"0.5.4","architecture":"WaveNet","sample_rate":48000,
"config":{"layers":[{"input_size":1,"condition_size":1,"channels":8,"head_size":4,"kernel_size":3,
"dilations":[1,2,4,8,16,32],"activation":"Tanh","gated":false,"head_bias":false},
{"input_size":8,"condition_size":1,"channels":4,"head_size":1,"kernel_size":3,
"dilations":[1,2,4,8,16,32],"activation":"Tanh","gated":false,"head_bias":true}],
"head":null,"head_scale":0.02},"weights":{w}}"#;

const LSTM: &str = r#"{"version":"0.5.4","architecture":"LSTM","sample_rate":48000,
"config":{"input_size":1,"hidden_size":16,"num_layers":1},"weights":{w}}"#;

fn gru() -> Gru {
    let w = weights(3 * 16 * 17 + 6 * 16 + 17);
    Gru::parse(&format!(
        r#"{{"input_size":1,"hidden_size":16,"num_layers":1,"sample_rate":48000,"weights":{w}}}"#
    ))
    .unwrap()
}

pub(super) fn learned(out: &mut Vec<Entry>) {
    use stave_dsp::learned::block::{
        self, Nonlinearity, ParallelHammerstein, Section, WienerHammerstein,
    };
    const F: &str = "learned";
    out.push(
        Entry::new(F, "WaveNet (NAM, strict)", Measure::Response, || {
            guarded(network(WAVENET), nam::Network::rate_mismatch)
        })
        .refuses(learned_refuses_but_48k),
    );
    out.push(
        Entry::new(F, "LSTM (NAM 1 x 16, strict)", Measure::Response, || {
            guarded(network(LSTM), nam::Network::rate_mismatch)
        })
        .refuses(learned_refuses_but_48k),
    );
    out.push(
        Entry::new(
            F,
            "LSTM (NAM 1 x 16, interpolated)",
            Measure::Response,
            || {
                let mut n = network(LSTM);
                n.set_rate_policy(RatePolicy::Interpolated);
                guarded(n, nam::Network::rate_mismatch)
            },
        )
        .refuses(interpolated_refuses),
    );
    out.push(
        Entry::new(F, "GRU (1 x 16, strict)", Measure::Response, || {
            guarded(gru(), Gru::rate_mismatch)
        })
        .refuses(learned_refuses_but_48k),
    );
    out.push(
        Entry::new(F, "GRU (1 x 16, interpolated)", Measure::Response, || {
            let mut g = gru();
            g.set_rate_policy(RatePolicy::Interpolated);
            guarded(g, Gru::rate_mismatch)
        })
        .refuses(interpolated_refuses),
    );
    // Block models fitted at 48 kHz on rational sections, which follow
    // any rate (a mismatch reported, nothing refused).
    let section = |hz: f64| {
        let w = std::f64::consts::TAU * hz / 48_000.0;
        let alpha = w.sin() / 1.4;
        let a0 = 1.0 + alpha;
        Section {
            b: [
                (1.0 - w.cos()) / 2.0 / a0,
                (1.0 - w.cos()) / a0,
                (1.0 - w.cos()) / 2.0 / a0,
            ],
            a: [-2.0 * w.cos() / a0, (1.0 - alpha) / a0],
        }
    };
    out.push(Entry::new(
        F,
        "WienerHammerstein (spline)",
        Measure::Response,
        move || {
            let knots: Vec<f64> = (0..24)
                .map(|k| (f64::from(k) / 23.0 * 2.0 - 1.0).powi(3) * 3.0)
                .collect();
            let spline = Nonlinearity::Spline {
                values: knots.iter().map(|&u| u.tanh()).collect(),
                knots,
            };
            let wh = WienerHammerstein::new(
                48_000.0,
                block::Linear::Rational(vec![section(700.0), section(5_000.0)]),
                spline,
                block::Linear::Rational(vec![section(9_000.0), section(12_000.0)]),
            );
            guarded(wh, WienerHammerstein::rate_mismatch)
        },
    ));
    out.push(
        Entry::new(
            F,
            "ParallelHammerstein (order 5)",
            Measure::Response,
            move || {
                let p = ParallelHammerstein::new(
                    48_000.0,
                    (0..5)
                        .map(|m| {
                            block::Linear::Rational(vec![
                                section(2_000.0 + 1_000.0 * f64::from(m));
                                2
                            ])
                        })
                        .collect(),
                );
                guarded(p, ParallelHammerstein::rate_mismatch)
            },
        )
        // An order-5 polynomial: twice its hot level is 32 times it.
        .bound(1e3),
    );
}
