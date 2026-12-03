//! **signal** — write a capture signal to play from anywhere.

use std::path::Path;

use bitdepth_capture::dataset::write_wav;

use crate::args::Args;
use crate::plan::Plan;

/// `signal ir|device --out <file.wav> [--sample-rate N] [signal flags]`.
pub fn run(kind: &str, mut args: Args) -> Result<(), String> {
    let out = args.required("out")?;
    let sample_rate = args.optional("sample-rate")?.unwrap_or(48_000);
    let plan = Plan::from_flags(kind, sample_rate, &mut args)?;
    args.finish()?;
    let signal = plan.signal();
    write_wav(Path::new(&out), sample_rate, std::slice::from_ref(&signal))?;
    println!(
        "wrote {out}: {kind} signal, {:.2} s at {sample_rate} Hz, mono f32",
        signal.len() as f64 / f64::from(sample_rate)
    );
    println!("play it from frame 0 and record the return from the same frame, then run `bitdepth-capture analyze {kind}`");
    Ok(())
}
