//! A `Param` event at frame 77 reaches the plugin at frame 77, and a
//! control set reaches it at the start of the next block.

mod common;

use bitdepth_engine::{Event, EventKind, Transport};
use common::{anvil, block, first_difference, param};

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn a_param_event_lands_on_its_frame() {
    let (mut plain, _) = anvil();
    let (mut changed, c) = anvil();
    let output = param(&c, &["output · output"]);
    for i in 0..2 {
        let a = block(&mut plain, i, &[], Transport::default());
        let events = [Event::new(
            77,
            EventKind::Param {
                index: output,
                value: 0.0,
            },
        )];
        let b = block(
            &mut changed,
            i,
            if i == 1 { &events } else { &[] },
            Transport::default(),
        );
        if i == 0 {
            assert_eq!(a, b, "identical before the change");
        } else {
            assert_eq!(first_difference(&a, &b), Some(77));
        }
    }
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn a_control_set_lands_at_the_next_block() {
    let (mut plain, _) = anvil();
    let (mut changed, mut c) = anvil();
    let output = param(&c, &["output · output"]);
    block(&mut plain, 0, &[], Transport::default());
    block(&mut changed, 0, &[], Transport::default());
    assert!(c.set_value(output, 0.0));
    let a = block(&mut plain, 1, &[], Transport::default());
    let b = block(&mut changed, 1, &[], Transport::default());
    assert_eq!(first_difference(&a, &b), Some(0));
    assert!(
        c.value(output).unwrap() < 1e-9,
        "the controller holds the set value"
    );
    assert!(c.display(output, 0.0).is_some());
}
