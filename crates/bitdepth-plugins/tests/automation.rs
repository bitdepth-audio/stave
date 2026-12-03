//! An automation lane drives a plugin parameter while the transport
//! plays, and wins over manual changes to it.

mod common;

use bitdepth_engine::automation::{Lane, LaneWriter, Point};
use bitdepth_engine::{Event, EventKind, Transport};
use bitdepth_plugins::{InsertControl, InsertProcessor};
use common::{anvil, block, param, BLOCK};

/// Anvil with its output level automated from 0.5 down to 0 over one
/// beat (24_000 frames at 120 BPM).
fn automated() -> (InsertProcessor, InsertControl, LaneWriter, u32) {
    let (mut p, c) = anvil();
    let output = param(&c, &["output · output"]);
    let (mut w, r) = Lane::new(4);
    w.publish(&[Point::linear(0.0, 0.5), Point::linear(1.0, 0.0)])
        .unwrap();
    p.automate(output, r).unwrap();
    bitdepth_engine::Processor::prepare(&mut p, common::RATE, BLOCK);
    (p, c, w, output)
}

fn playing(block: usize) -> Transport {
    Transport {
        playing: true,
        position: (block * BLOCK) as u64,
        ..Transport::default()
    }
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn a_lane_moves_the_parameter_while_playing() {
    let (mut plain, _) = anvil();
    let (mut p, mut c, _w, output) = automated();
    let blocks = 8;
    let mut moved = false;
    for i in 0..blocks {
        let a = block(&mut plain, i, &[], playing(i));
        let b = block(&mut p, i, &[], playing(i));
        moved |= a != b;
    }
    assert!(moved, "the automated output differs");
    c.poll();
    let want = 0.5 * (1.0 - (blocks * BLOCK) as f64 / 24_000.0);
    let got = c.value(output).unwrap();
    assert!(
        (got - want).abs() < 2e-3,
        "controller follows the lane: {got} vs {want}"
    );
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn a_live_lane_overrides_param_events_and_sets() {
    let (mut a, _, _wa, output) = automated();
    let (mut b, mut cb, _wb, _) = automated();
    let event = [Event::new(
        10,
        EventKind::Param {
            index: output,
            value: 1.0,
        },
    )];
    for i in 0..4 {
        assert!(cb.set_value(output, 1.0));
        assert_eq!(
            block(&mut a, i, &[], playing(i)),
            block(&mut b, i, &event, playing(i)),
            "block {i}"
        );
    }
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn an_inactive_lane_leaves_the_parameter_manual() {
    let (mut a, _, w, output) = automated();
    let (mut plain, _) = anvil();
    w.set_active(false);
    let event = [Event::new(
        0,
        EventKind::Param {
            index: output,
            value: 0.25,
        },
    )];
    assert_eq!(
        block(&mut a, 0, &event, playing(0)),
        block(&mut plain, 0, &event, playing(0))
    );
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn old_automation_echo_does_not_rewind_a_new_manual_edit() {
    let (mut p, mut c, w, output) = automated();
    block(&mut p, 0, &[], playing(0));
    // The lane's last block has an echo waiting for the next UI poll.
    w.set_active(false);
    assert!(c.set_value(output, 0.8));
    block(&mut p, 1, &[], playing(1));
    c.poll();
    assert!((c.value(output).unwrap() - 0.8).abs() < 1e-6);
}
