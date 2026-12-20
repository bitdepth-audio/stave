//! Load a VST3 the way Bloom does, a step at a time, to find where an
//! ARA plug-in misbehaves:
//!
//! ```text
//! ara_probe <bundle.vst3> plain     open, process silence, close
//! ara_probe <bundle.vst3> factory   load the ARA factory on its own
//! ara_probe <bundle.vst3> offer     open with the ARA hook (no binding)
//! ```
//! `STAVE_HOST_TRACE=1` streams the load trace.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use stave_host::config::HostConfig;
use stave_host::instance::Instance;
use stave_host::plugin::ara::{AraBinding, AraFactory};
use stave_host::plugin::LoadedPlugin;

fn run_for(plugin: &mut LoadedPlugin, secs: f64) {
    let layout = plugin.layout();
    let n = 256;
    let ins: Vec<Vec<f32>> = vec![vec![0.0; n]; layout.inputs];
    let mut outs: Vec<Vec<f32>> = vec![vec![0.0; n]; layout.outputs];
    let start = Instant::now();
    let mut blocks = 0u64;
    while start.elapsed().as_secs_f64() < secs {
        let in_refs: Vec<&[f32]> = ins.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
        plugin.process(&in_refs, &mut out_refs, &[]);
        blocks += 1;
        std::thread::sleep(Duration::from_micros(5800));
    }
    println!("processed {blocks} blocks");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let bundle = PathBuf::from(args.next().expect("bundle path"));
    let modes: Vec<String> = args.collect();
    for mode in modes {
        println!("=== {mode}");
        step(&bundle, &mode);
    }
}

fn step(bundle: &std::path::Path, mode: &str) {
    let bundle = bundle.to_path_buf();
    let config = HostConfig {
        sample_rate: stave_host::config::SampleRate::new(44_100.0).expect("rate"),
        ..HostConfig::default()
    };
    match mode {
        "plain" => {
            let mut p = LoadedPlugin::open(&bundle, config).expect("open");
            println!("opened: {:?}", p.info().class.name);
            run_for(&mut p, 5.0);
            drop(p);
            println!("closed");
        }
        "factory" => {
            let f = AraFactory::load(&bundle)
                .expect("load")
                .expect("an ARA factory");
            println!("factory: {:?} generation {}", f.info(), f.generation());
            std::thread::sleep(Duration::from_secs(3));
            drop(f);
            println!("released");
        }
        "offer" => {
            let mut hook = |b: AraBinding<'_>| {
                println!("offered: {:?}", b.factory());
                Ok(())
            };
            let mut p =
                LoadedPlugin::open_ara(&bundle, config, None, None, &mut hook).expect("open");
            println!("opened (not bound)");
            run_for(&mut p, 5.0);
            drop(p);
            println!("closed");
        }
        "sleep" => std::thread::sleep(Duration::from_secs(3)),
        m => eprintln!("unknown mode {m}"),
    }
}
