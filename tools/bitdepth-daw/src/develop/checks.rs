//! Checking a plugin with the framework's tools: `stave validate` (the
//! validation suite, each check on a fresh instance) and `stave bench`
//! (CPU against the real-time budget, reported and measured latency,
//! output measures), both from stave-host through the `stave` command
//! (tools/stave-cli).
//!
//! They run as child processes on the bundle the insert plays, at the
//! session's rate and block size, never inside Bloom: a plugin that
//! crashes under test takes only the checker down.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::job::{Job, Kind, Run, Step};

/// The `stave` command: `$STAVE_BIN`, else on PATH, else built in the
/// framework checkout.
pub fn stave_cli(framework: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("STAVE_BIN")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let on_path = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(PathBuf::from)
        .chain([home.join(".cargo/bin")])
        .map(|d| d.join("stave"))
        .find(|p| p.is_file());
    on_path.or_else(|| Some(framework.join("target/release/stave")).filter(|p| p.is_file()))
}

/// The steps that build the `stave` command in the framework checkout.
pub fn build_cli(framework: &Path) -> Vec<Step> {
    vec![Step::Run(Run::new(
        "nice",
        &[
            "-n",
            "10",
            "cargo",
            "build",
            "--release",
            "--color",
            "never",
            "-p",
            "stave-cli",
        ],
        framework.to_path_buf(),
    ))]
}

/// The steps that run check `kind` (validate or bench) on `bundle` with
/// `cli` at `rate` and `block`; the job's result is the report's summary.
pub fn steps(kind: Kind, cli: &Path, bundle: &Path, rate: f64, block: usize) -> Vec<Step> {
    let command = if kind == Kind::Bench {
        "bench"
    } else {
        "validate"
    };
    let (rate, block) = (format!("{}", rate.round()), block.to_string());
    let mut args = vec![
        "-n",
        "10",
        cli.to_str().unwrap_or("stave"),
        command,
        bundle.to_str().unwrap_or(""),
        "--rate",
        &rate,
        "--block",
        &block,
        "--json",
    ];
    if kind == Kind::Bench {
        args.extend(["--seconds", "3"]);
    }
    let run = Run {
        capture: true,
        ..Run::new("nice", &args, std::env::temp_dir())
    };
    vec![Step::Do(Box::new(move |j: &Job| {
        // A failing suite exits 1 with its report: read it either way.
        let ran = j.command(&run);
        let report: Option<Value> = serde_json::from_str(j.stdout().trim()).ok();
        match report {
            Some(r) if r.get("error").is_none() => {
                let summary = if kind == Kind::Bench {
                    bench_summary(&r)
                } else {
                    validate_summary(&r)
                };
                for line in summary["lines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    j.log(line.to_string());
                }
                j.set_result(summary);
                ran
            }
            Some(r) => Err(r["error"]["message"]
                .as_str()
                .unwrap_or("the check failed")
                .to_string()),
            None => ran.and(Err("the check printed no report".into())),
        }
    }))]
}

/// What a validation report says: each failed check, and the count.
pub fn validate_summary(r: &Value) -> Value {
    let checks = r["checks"].as_array().cloned().unwrap_or_default();
    let failed: Vec<Value> = checks
        .iter()
        .filter(|c| c["status"].as_str() == Some("fail"))
        .map(|c| json!({ "check": c["check"], "details": c["details"] }))
        .collect();
    let mut lines = vec![format!(
        "{}: {} checks, {} failed",
        if failed.is_empty() {
            "PASSED"
        } else {
            "FAILED"
        },
        checks.len(),
        failed.len()
    )];
    lines.extend(failed.iter().map(|f| {
        format!(
            "  {}: {}",
            f["check"].as_str().unwrap_or("?"),
            detail(&f["details"])
        )
    }));
    json!({ "passed": failed.is_empty(), "checks": checks.len(), "failed": failed, "lines": lines })
}

/// A check's details on one line: its text, or its numbers as JSON.
fn detail(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// What a bench report says: CPU against the budget, latency reported
/// against measured, and its warnings.
pub fn bench_summary(r: &Value) -> Value {
    let reported = r["latency"]["reported"].as_u64();
    // The first channel's impulse onset, where the bench could measure it.
    let measured = r["latency"]["measured"]
        .as_array()
        .and_then(|m| m.iter().find_map(|c| c["onset"].as_u64()));
    let cpu = &r["cpu"]["rt_pct"];
    let (mean, p99, max) = (
        cpu["mean"].as_f64(),
        cpu["p99"].as_f64(),
        cpu["max"].as_f64(),
    );
    let warnings: Vec<String> = r["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_string))
        .collect();
    let pct = |v: Option<f64>| v.map_or("?".to_string(), |v| format!("{v:.2} %"));
    let frames = |v: Option<u64>| v.map_or("?".to_string(), |v| v.to_string());
    let mut lines = vec![
        format!(
            "CPU: mean {}, p99 {}, max {} of real time",
            pct(mean),
            pct(p99),
            pct(max)
        ),
        format!(
            "Latency: reported {} samples, measured {}",
            frames(reported),
            frames(measured)
        ),
    ];
    if let (Some(a), Some(b)) = (reported, measured) {
        if a != b {
            lines.push(format!(
                "  the reported latency is off by {} samples",
                b as i64 - a as i64
            ));
        }
    }
    lines.extend(warnings.iter().map(|w| format!("warning: {w}")));
    json!({ "cpu_pct": { "mean": mean, "p99": p99, "max": max }, "latency": { "reported": reported, "measured": measured }, "warnings": warnings, "lines": lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bench_report_reads_as_cpu_and_latency() {
        let r = json!({
            "cpu": { "rt_pct": { "mean": 1.234, "p99": 2.5, "max": 7.0 } },
            "latency": { "reported": 2047, "measured": [{ "onset": 2047, "peak": 2050 }, null] },
            "warnings": ["debug build"],
        });
        let s = bench_summary(&r);
        assert_eq!(s["latency"]["measured"], 2047);
        assert_eq!(
            s["lines"][0],
            "CPU: mean 1.23 %, p99 2.50 %, max 7.00 % of real time"
        );
        assert_eq!(
            s["lines"][1],
            "Latency: reported 2047 samples, measured 2047"
        );
        assert_eq!(s["lines"][2], "warning: debug build");
        let off =
            bench_summary(&json!({ "latency": { "reported": 0, "measured": [{ "onset": 64 }] } }));
        assert_eq!(
            off["lines"][2],
            "  the reported latency is off by 64 samples"
        );
    }

    /// With `STAVE_BIN` set and Bitdepth Contour installed: both checks run
    /// for real in child processes and their reports read back.
    #[test]
    fn real_checks_run_outside_bloom_and_report() {
        let (Some(cli), Some(home)) = (
            std::env::var_os("STAVE_BIN").map(PathBuf::from),
            std::env::var_os("HOME"),
        ) else {
            eprintln!("STAVE_BIN is not set: skipped");
            return;
        };
        let bundle = PathBuf::from(home).join("Library/Audio/Plug-Ins/VST3/BitdepthContour.vst3");
        if !bundle.is_dir() {
            eprintln!("Bitdepth Contour is not installed: skipped");
            return;
        }
        for kind in [Kind::Bench, Kind::Validate] {
            let job = Job::start(
                1,
                kind,
                "real".into(),
                None,
                steps(kind, &cli, &bundle, 48_000.0, 256),
            );
            let t = std::time::Instant::now();
            while job.running() && t.elapsed() < std::time::Duration::from_secs(120) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(
                job.status(),
                super::super::job::Status::Done,
                "{:?}",
                job.lines(0).0
            );
            let r = job.result().unwrap();
            match kind {
                Kind::Bench => assert_eq!(r["latency"]["reported"], r["latency"]["measured"]),
                _ => assert_eq!(r["passed"], true),
            }
        }
    }

    #[test]
    fn a_validation_report_names_its_failures() {
        let r = json!({ "checks": [
            { "check": "state_roundtrip", "status": "pass", "details": "" },
            { "check": "bypass", "status": "fail", "details": { "difference_db": 3.0 } },
        ], "failures": 1 });
        let s = validate_summary(&r);
        assert_eq!(s["passed"], false);
        assert_eq!(s["lines"][0], "FAILED: 2 checks, 1 failed");
        assert_eq!(s["lines"][1], "  bypass: {\"difference_db\":3.0}");
    }
}
