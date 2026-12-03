//! The catalog finds the Bitdepth plugins installed on this machine and
//! lists them before everything else.

use bitdepth_plugins::{scan, Format, PluginId};

#[test]
#[ignore = "needs the Bitdepth plugins installed in ~/Library/Audio/Plug-Ins (run with --run-ignored all)"]
fn finds_installed_bitdepth_plugins_first() {
    let started = std::time::Instant::now();
    let all = scan();
    let elapsed = started.elapsed();
    let anvil = all
        .iter()
        .find(|i| i.format == Format::Vst3 && i.name == "BitdepthAnvil")
        .expect("BitdepthAnvil.vst3 is installed");
    assert!(matches!(&anvil.id, PluginId::Bundle(p) if p.ends_with("BitdepthAnvil.vst3")));
    assert_eq!(anvil.vendor, "Bitdepth Audio");

    let first_other = all
        .iter()
        .position(|i| !i.is_bitdepth())
        .unwrap_or(all.len());
    assert!(first_other > 0, "no Bitdepth plugins listed");
    assert!(
        all[first_other..].iter().all(|i| !i.is_bitdepth()),
        "a Bitdepth plugin after the others"
    );
    let names: Vec<String> = all[first_other..]
        .iter()
        .map(|i| i.name.to_lowercase())
        .collect();
    assert!(
        names.windows(2).all(|w| w[0] <= w[1]),
        "the rest are alphabetical"
    );
    println!(
        "{} plugins ({first_other} Bitdepth) in {elapsed:?}",
        all.len()
    );
}
