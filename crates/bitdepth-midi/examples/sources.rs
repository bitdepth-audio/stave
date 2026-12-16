//! Lists the MIDI sources, and with `--listen SECONDS` prints what they
//! send for that long (and the sources again whenever they change).
//!
//!     cargo run -p bitdepth-midi --example sources -- --listen 20
//!
//! Exits non-zero if the input does not open, and 2 with the usage for
//! any other arguments.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use bitdepth_midi::{host_now, host_to_nanos, sources, Input, Source};

fn list(found: &[Source]) {
    println!("{} MIDI source(s)", found.len());
    for s in found {
        println!("  {:08x}  {}", s.id, s.name);
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => Ok(None),
        ["--listen", n] => n.parse::<u64>().map(Some).map_err(drop),
        _ => Err(()),
    };
    let Ok(seconds) = seconds else {
        eprintln!("usage: sources [--listen SECONDS]");
        return ExitCode::from(2);
    };
    let mut found = sources();
    list(&found);
    let Some(seconds) = seconds else {
        return ExitCode::SUCCESS;
    };
    let (_input, mut rx) = match Input::open() {
        Ok(opened) => opened,
        Err(e) => {
            eprintln!("opening the input: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("listening for {seconds} s");
    rx.wake_on_input(std::thread::current());
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut received = 0u64;
    while Instant::now() < end {
        let now = host_now();
        rx.drain(|m| {
            received += 1;
            let age = host_to_nanos(now.saturating_sub(m.time)) as f64 / 1e6;
            println!("  {:08x}  {age:7.3} ms ago  {:?}", m.source, m.event);
        });
        let current = sources();
        if current != found {
            found = current;
            list(&found);
        }
        std::thread::park_timeout(Duration::from_millis(250));
    }
    println!("{received} message(s), {} dropped", rx.dropped());
    ExitCode::SUCCESS
}
