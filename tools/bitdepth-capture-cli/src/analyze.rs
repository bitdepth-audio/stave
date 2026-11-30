//! **analyze** — turn a recording made elsewhere into a capture folder.

use std::path::Path;

use bitdepth_capture::dataset::read_wav;
use bitdepth_capture::{device, ir, write_capture, Capture};

use crate::args::Args;
use crate::ir_flags;
use crate::plan::Plan;

/// The largest sample difference between `--signal` and the plan's
/// signal (a 24-bit re-export still matches).
const SIGNAL_TOLERANCE: f32 = 1e-4;

/// `analyze ir|device --signal <wav> --recorded <wav> --name <device>
/// --dir <folder> [signal flags] [ir: --round-trip N --normalize …]`.
pub fn run(kind: &str, mut args: Args) -> Result<(), String> {
    let signal_path = args.required("signal")?;
    let recorded_path = args.required("recorded")?;
    let name = args.required("name")?;
    let dir = args.required("dir")?;

    let sent = read_wav(Path::new(&signal_path))?;
    if sent.channels.len() != 1 {
        return Err(format!(
            "{signal_path}: the signal is mono, this has {} channels",
            sent.channels.len()
        ));
    }
    let recorded = read_wav(Path::new(&recorded_path))?;
    if recorded.sample_rate != sent.sample_rate {
        return Err(format!(
            "{recorded_path} is at {} Hz, the signal at {} Hz",
            recorded.sample_rate, sent.sample_rate
        ));
    }
    let mut plan = Plan::from_flags(kind, sent.sample_rate, &mut args)?;
    if let Plan::Ir(p) = &plan {
        plan = Plan::Ir(ir::Plan::new(
            p.sample_rate(),
            ir_flags::analysis(&mut args, *p.options())?,
        )?);
    }
    args.finish()?;
    check_signal(&plan.signal(), &sent.channels[0], &signal_path)?;

    let capture = match &plan {
        Plan::Ir(p) => {
            let r = ir::analyze(p, &recorded.channels)?;
            println!(
                "ir: {} ch × {} frames, onset {} frames (device latency {}), noise floor {:.1} dBFS, peak SNR {:.1} dB",
                r.ir.len(),
                r.ir[0].len(),
                r.onset_frames,
                r.latency_frames,
                r.noise_floor_dbfs,
                r.peak_snr_db
            );
            println!(
                "    harmonics 2–5 {:.1?} dB, passes {:?}, repeat ESR {:.2e}, drift {:.2} ppm, clipped {}",
                r.harmonics_db, r.passes_used, r.repeat_esr, r.drift_ppm, r.clipped
            );
            Capture::ir(&name, p, &recorded.channels, r)?
        }
        Plan::Device(p) => {
            let r = device::analyze(p, &recorded.channels)?;
            let q = &r.quality;
            println!(
                "device: latency {} frames ({:.3}), noise floor {:.1} dBFS, repeat ESR {:.2e}, drift {:.2} ppm, clipped {} ({} frames), peak {:.1} dBFS",
                r.latency_frames, r.latency_exact, q.noise_floor_dbfs, q.repeat_esr, q.drift_ppm, q.clipped, r.clipped_frames, r.peak_dbfs
            );
            Capture::device(&name, p, r)
        }
    };
    write_capture(Path::new(&dir), &capture)?;
    println!("wrote {dir}");
    Ok(())
}

fn check_signal(planned: &[f32], given: &[f32], path: &str) -> Result<(), String> {
    let same = planned.len() == given.len()
        && planned
            .iter()
            .zip(given)
            .all(|(a, b)| (a - b).abs() <= SIGNAL_TOLERANCE);
    if same {
        Ok(())
    } else {
        Err(format!(
            "{path} is not the signal these flags make: pass `analyze` the same sample rate and signal flags given to `signal`"
        ))
    }
}
