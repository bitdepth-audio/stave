//! **IR flags** — the impulse-response options a command line can set.
//! `signal ir` and `analyze ir` must be given the same ones (the
//! analysis checks the signal file against them).

use bitdepth_capture::ir::{Normalize, Options};

use crate::args::Args;

/// Options from `--start-hz --end-hz --sweep-seconds --tail-seconds
/// --repetitions --level-dbfs`, the rest default.
pub fn options(args: &mut Args) -> Result<Options, String> {
    let d = Options::default();
    Ok(Options {
        start_hz: args.optional("start-hz")?.unwrap_or(d.start_hz),
        end_hz: args.optional("end-hz")?.unwrap_or(d.end_hz),
        sweep_seconds: args.optional("sweep-seconds")?.unwrap_or(d.sweep_seconds),
        tail_seconds: args.optional("tail-seconds")?.unwrap_or(d.tail_seconds),
        repetitions: args.optional("repetitions")?.unwrap_or(d.repetitions),
        level_dbfs: args.optional("level-dbfs")?.unwrap_or(d.level_dbfs),
        ..d
    })
}

/// Analysis-only options: `--round-trip <frames>` and `--normalize
/// none | peak:<dBFS> | loudness:<dB>`.
pub fn analysis(args: &mut Args, options: Options) -> Result<Options, String> {
    let normalize = match args.optional::<String>("normalize")? {
        None => options.normalize,
        Some(v) => normalize(&v)?,
    };
    Ok(Options {
        round_trip_frames: args
            .optional("round-trip")?
            .unwrap_or(options.round_trip_frames),
        normalize,
        ..options
    })
}

fn normalize(v: &str) -> Result<Normalize, String> {
    let bad = || format!("--normalize {v:?}: use none, peak:<dBFS> or loudness:<dB>");
    match v.split_once(':') {
        None if v == "none" => Ok(Normalize::None),
        Some(("peak", x)) => Ok(Normalize::Peak {
            dbfs: x.parse().map_err(|_| bad())?,
        }),
        Some(("loudness", x)) => Ok(Normalize::Loudness {
            db: x.parse().map_err(|_| bad())?,
        }),
        _ => Err(bad()),
    }
}
