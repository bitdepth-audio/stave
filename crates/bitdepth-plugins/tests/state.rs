//! A plugin's state round-trips through the control.

mod common;

use bitdepth_engine::Transport;
use common::{anvil, block, param};

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn state_round_trips() {
    let (mut p, mut c) = anvil();
    let gain = param(&c, &["gain · gain"]);
    assert!(c.set_value(gain, 0.2));
    block(&mut p, 0, &[], Transport::default());
    let saved = c.save_state().expect("saves");
    assert!(!saved.is_empty());

    assert!(c.set_value(gain, 0.9));
    block(&mut p, 1, &[], Transport::default());
    assert!((c.value(gain).unwrap() - 0.9).abs() < 1e-6);

    c.load_state(&saved).expect("loads");
    assert!((c.value(gain).unwrap() - 0.2).abs() < 1e-6, "restored: {:?}", c.value(gain));
}

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn presets_are_listed_and_applied() {
    let (_p, mut c) = anvil();
    let presets = c.presets().to_vec();
    assert!(presets.len() > 1, "Anvil lists presets: {presets:?}");
    assert!(c.apply_preset(1));
    assert!(!c.apply_preset(presets.len()));
}
