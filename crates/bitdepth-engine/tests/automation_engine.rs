//! End to end: a gain automated by a ramp lane, fed a constant 1.0 over
//! a running transport, outputs the sample-accurate ramp.

mod common;

use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::{
    Engine, EngineConfig, Event, EventKind, Gain, GraphDesc, NodeId, ProcessContext, Processor,
    TransportCommand,
};
use common::{render, AutoGain};

/// Outputs 1.0 on every channel.
struct Ones;

impl Processor for Ones {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(1.0);
        }
    }
}

#[test]
fn automated_gain_follows_the_ramp_per_sample() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let (mut w, r) = Lane::new(4);
    // 120 BPM at 48 kHz: beat 2 is sample 48_000. Ramp 0 → 1 over beats 0..2,
    // then hold; the map doubles it so the gain ends at 2.0.
    w.publish(&[Point::linear(0.0, 0.0), Point::linear(2.0, 1.0)])
        .unwrap();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Ones)
        .add(NodeId(2), 1, 1, AutoGain::new(0.25, r, |v| 2.0 * v))
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();

    // Stopped: the manual gain applies, and events still change it.
    let out = render(&mut a, 2, 64, 1).remove(0);
    assert!(out.iter().all(|x| *x == 0.25));
    h.send_event(
        NodeId(2),
        Event::new(
            0,
            EventKind::Param {
                index: Gain::PARAM_GAIN,
                value: 0.5,
            },
        ),
    );
    assert!(render(&mut a, 1, 64, 1)[0].iter().all(|x| *x == 0.5));

    h.transport(TransportCommand::Play);
    let blocks = 48_000 / 64 + 10;
    let out = render(&mut a, blocks, 64, 1).remove(0);
    for (n, x) in out.iter().enumerate() {
        let want = if n < 48_000 {
            2.0 * n as f64 / 48_000.0
        } else {
            2.0
        };
        assert!(
            (f64::from(*x) - want).abs() < 1e-6,
            "sample {n}: {x} vs {want}"
        );
    }

    // Deactivated (a manual override): the gain keeps the last automated value.
    w.set_active(false);
    assert!(render(&mut a, 1, 64, 1)[0].iter().all(|x| *x == 2.0));
    h.send_event(
        NodeId(2),
        Event::new(
            0,
            EventKind::Param {
                index: Gain::PARAM_GAIN,
                value: 0.75,
            },
        ),
    );
    assert!(render(&mut a, 1, 64, 1)[0].iter().all(|x| *x == 0.75));
}
