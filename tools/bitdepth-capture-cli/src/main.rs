//! `bitdepth-capture` — capture hardware with any DAW: write the signal,
//! play it out and record the return, then analyze the recording into a
//! capture folder (see the `bitdepth_capture::dataset` docs).

mod analyze;
mod args;
mod ir_flags;
mod plan;
mod signal;

const USAGE: &str = "\
bitdepth-capture signal  ir|device --out <signal.wav> [--sample-rate 48000] [signal flags]
bitdepth-capture analyze ir|device --signal <signal.wav> --recorded <rec.wav>
                                   --name <device name> --dir <capture folder> [signal flags]

  Play signal.wav from frame 0 and record the hardware's return starting at
  the same frame (export the return from the signal's start); analyze reads
  the sample rate from signal.wav and checks it against the flags.

signal flags (give analyze the same ones):
  --level-dbfs <dB>        ir: sweep peak (default -12); device: send level (default 0)
  ir only: --start-hz 20  --end-hz 20000  --sweep-seconds 10  --tail-seconds 4  --repetitions 3

analyze ir only:
  --round-trip <frames>    the interface's own round trip, reported as latency past it
  --normalize none|peak:<dBFS>|loudness:<dB>   (default none: the measured gain)
";

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&words) {
        eprintln!("bitdepth-capture: {e}");
        std::process::exit(1);
    }
}

fn run(words: &[String]) -> Result<(), String> {
    let (command, kind, rest) = match words {
        [c, k, rest @ ..] => (c.as_str(), k.as_str(), rest),
        _ => {
            print!("{USAGE}");
            return Ok(());
        }
    };
    let args = args::Args::parse(rest)?;
    match command {
        "signal" => signal::run(kind, args),
        "analyze" => analyze::run(kind, args),
        other => Err(format!("unknown command {other:?}\n\n{USAGE}")),
    }
}
