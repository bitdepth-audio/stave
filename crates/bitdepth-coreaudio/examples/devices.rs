//! Lists the audio devices this crate sees, one per line, defaults
//! marked. Fails (exit 1) if there is no output device to open.
//!
//!     cargo run -p bitdepth-coreaudio --example devices

use bitdepth_coreaudio::{default_device, devices};
use std::process::ExitCode;

fn main() -> ExitCode {
    let list = match devices() {
        Ok(list) => list,
        Err(e) => {
            eprintln!("could not list devices: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("{} devices", list.len());
    for d in &list {
        let mark = match (d.is_default_input, d.is_default_output) {
            (true, true) => "default in+out",
            (true, false) => "default in",
            (false, true) => "default out",
            (false, false) => "",
        };
        println!(
            "  id {:<3} in {:<2} out {:<2} {:>6} Hz  buffer {}..={}  {:?} (uid {:?}) {mark}",
            d.id.0,
            d.input_channels,
            d.output_channels,
            d.nominal_sample_rate,
            d.buffer_frames.min,
            d.buffer_frames.max,
            d.name,
            d.uid,
        );
        println!("      rates {:?}", d.sample_rates);
    }
    for (input, direction) in [(false, "output"), (true, "input")] {
        match default_device(input) {
            Ok(id) => println!("default {direction}: id {}", id.0),
            Err(e) => println!("default {direction}: none ({e})"),
        }
    }
    if list.iter().any(|d| d.output_channels > 0) {
        ExitCode::SUCCESS
    } else {
        eprintln!("no output device");
        ExitCode::FAILURE
    }
}
