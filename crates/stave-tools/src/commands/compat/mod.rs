//! The host pass (FRAMEWORK.md F-DAW): `compat case` generates what every
//! host plays through a plugin, `compat reference` plays it through
//! stave-host for the reference, and `compat compare` nulls a host's
//! bounce against that reference. Host drivers (REAPER, Bloom …) run the
//! case in a DAW; these are the parts that need no DAW.

pub mod case;
pub mod null;

use std::num::NonZeroUsize;
use std::path::Path;

use serde_json::json;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::drive::Driver;
use stave_host::instance::Instance;
use stave_host::note::{Note, NoteSchedule};
use stave_host::opened::Opened;
use stave_host::wav;
use stave_measure::signal::Recording;

use self::case::{Budget, Case};
use super::bench::write_wav;
use crate::command::{
    causes, Artefact, CommandError, CommandInfo, Context, Field, Input, Kind, Outcome,
};
use crate::target::Target;

const PLUGIN: Field = Field::positional(
    "target",
    Kind::String,
    "The plugin: PLUGIN.clap, PLUGIN.vst3, au:NAME or stage:NAME (no settings: the case is the default state)",
);
const CASE_FILE: Field =
    Field::flag("case", Kind::String, "The case file (from `compat case`)").required();

pub const CASE: CommandInfo = CommandInfo {
    id: "compat.case",
    title: "Generate a host-pass case",
    summary: "What every host plays through a plugin: stimulus, notes, one automated param, the null budget",
    description: "Open the plugin at 48 kHz with 512-frame blocks and write its case as JSON: a 4 s log sweep \
                  plus pink noise for an effect (a fixed note schedule for an instrument), then silence for \
                  its tail; one param ramped from its default halfway to its farther end, held per block \
                  (the first continuous, automatable param unless --param names one), with each point's \
                  value and normalized position; and the budget its bounces must null to.",
    inputs: &[
        PLUGIN,
        Field::flag("out", Kind::String, "The case file to write").required(),
        Field::flag("param", Kind::String, "Automate this param instead of the first automatable one"),
        Field::flag(
            "budget",
            Kind::String,
            "strict[:PEAK_DBFS] (the residual's peak) or relative[:DB] (its RMS against the reference's), \
             for a plugin that declares non-determinism",
        )
        .default("strict:-90"),
    ],
    outputs: &[
        Field::flag("out", Kind::String, "The case file written").required(),
        Field::flag("case", Kind::Json, "The case").required(),
    ],
    long_running: false,
};

/// The case's host configuration.
fn config(rate: f64, block: usize) -> Result<HostConfig, CommandError> {
    Ok(HostConfig {
        sample_rate: SampleRate::new(rate)
            .map_err(|_| CommandError::Usage(format!("rate: {rate} is not a positive rate")))?,
        max_block: NonZeroUsize::new(block)
            .ok_or_else(|| CommandError::Usage("block: at least 1".into()))?,
        ..HostConfig::default()
    })
}

/// Open the plugin a compat command names: a bare target, no settings.
fn open(input: &Input, config: HostConfig) -> Result<Opened, CommandError> {
    let target = Target::parse(input.str("target")?)?;
    if target.session().is_some() || target.preset.is_some() || !target.settings.is_empty() {
        return Err(CommandError::Usage(
            "target: a plugin with no session, preset or settings (a case plays the default state)"
                .into(),
        ));
    }
    Opened::open(Path::new(&target.head), config).map_err(|e| CommandError::Failed(causes(&e)))
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), CommandError> {
    let mut text =
        serde_json::to_string_pretty(value).map_err(|e| CommandError::Failed(e.to_string()))?;
    text.push('\n');
    std::fs::write(path, text).map_err(|e| CommandError::Failed(format!("{}: {e}", path.display())))
}

pub fn read_case(path: &Path) -> Result<Case, CommandError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CommandError::Failed(format!("{}: {e}", path.display())))?;
    let case: Case = serde_json::from_str(&text)
        .map_err(|e| CommandError::Failed(format!("{}: not a case: {e}", path.display())))?;
    if case.schema != case::SCHEMA {
        return Err(CommandError::Failed(format!(
            "{}: case schema {} (this tool reads {})",
            path.display(),
            case.schema,
            case::SCHEMA
        )));
    }
    Ok(case)
}

pub fn generate_case(input: &Input, _: &mut Context<'_>) -> Result<Outcome, CommandError> {
    let out = input
        .path("out")
        .ok_or_else(|| CommandError::Usage("out is required".into()))?;
    let budget = Budget::parse(input.str("budget")?).map_err(CommandError::Usage)?;
    let mut opened = open(input, config(case::RATE, case::BLOCK)?)?;
    let name = opened.name();
    let case = case::generate(opened.instance(), name, input.opt_str("param"), budget)
        .map_err(CommandError::Failed)?;
    write_json(&out, &case)?;
    let text = format!(
        "wrote {}: {} ({} in / {} out, latency {}), {} s + {} s tail, automating {}",
        out.display(),
        case.plugin,
        case.inputs,
        case.outputs,
        case.latency,
        case.seconds,
        case.tail_seconds,
        case.automation
            .as_ref()
            .map_or("nothing", |a| a.param.as_str())
    );
    Ok(
        Outcome::ok(json!({ "out": out, "case": case }), text)?.with(Artefact::new(
            out,
            "application/json",
            "case",
        )),
    )
}

pub const REFERENCE: CommandInfo = CommandInfo {
    id: "compat.reference",
    title: "Play a case for the reference",
    summary: "Play a host-pass case through stave-host and write the reference a bounce is nulled against",
    description: "Open the plugin fresh at the case's rate and block, play the case's stimulus (or notes) \
                  block by block with its automation held per block, and write the whole case, stimulus and \
                  tail, as a 32-bit float WAV. --stimulus also writes the input a host plays (an effect's).",
    inputs: &[
        PLUGIN,
        CASE_FILE,
        Field::flag("out", Kind::String, "The reference WAV to write").required(),
        Field::flag("stimulus", Kind::String, "Also write the case's input here (32-bit float WAV)"),
    ],
    outputs: &[
        Field::flag("out", Kind::String, "The reference written").required(),
        Field::flag("frames", Kind::Integer, "Frames per channel").required(),
        Field::flag("channels", Kind::Integer, "Output channels").required(),
        Field::flag("latency", Kind::Integer, "The latency the plugin reports now").required(),
        Field::flag("warnings", Kind::Strings, "Where the plugin no longer matches its case").required(),
    ],
    long_running: true,
};

/// Play `case` through `inst`: every output channel, `case.frames()` long.
pub fn play(inst: &mut dyn Instance, case: &Case, input: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
    let notes: Vec<Note> = case.notes.iter().copied().map(Note::from).collect();
    let schedule = NoteSchedule::new(&notes, case.sample_rate);
    let signal = Recording {
        channels: std::sync::Arc::new(input),
    };
    let total = case.frames();
    let mut drv = Driver::with_block(inst, case.block);
    let block = drv.block() as u64;
    let mut out = Vec::new();
    while drv.frame() < total {
        if let Some(a) = &case.automation {
            if let Some(v) = a.value_at(drv.frame()) {
                let _ = drv.instance().set_param(&a.param, v);
            }
        }
        let n = block.min(total - drv.frame());
        let cap = drv.capture(n, &signal, &schedule);
        if out.is_empty() {
            out = vec![Vec::with_capacity(total as usize); cap.channels.len()];
        }
        for (o, c) in out.iter_mut().zip(cap.channels) {
            o.extend(c);
        }
    }
    out
}

pub fn reference(input: &Input, cx: &mut Context<'_>) -> Result<Outcome, CommandError> {
    let case = read_case(&input.path("case").unwrap_or_default())?;
    let out = input
        .path("out")
        .ok_or_else(|| CommandError::Usage("out is required".into()))?;
    let mut opened = open(input, config(case.sample_rate, case.block)?)?;
    let inst = opened.instance();
    let layout = inst.layout();
    let mut warnings = Vec::new();
    if (layout.inputs, layout.outputs) != (case.inputs, case.outputs) {
        warnings.push(format!(
            "the plugin is {} in / {} out, the case {} in / {} out",
            layout.inputs, layout.outputs, case.inputs, case.outputs
        ));
    }
    let latency = inst.latency();
    if latency != case.latency {
        warnings.push(format!("latency {latency}, the case's {}", case.latency));
    }
    cx.progress(
        0.0,
        None,
        format!("playing the case through {}", case.plugin),
    );
    let stimulus = case.input();
    let mut outcome_artefacts = Vec::new();
    if let Some(path) = input.path("stimulus") {
        if case.inputs > 0 {
            write_wav(&path, case.sample_rate, stimulus.clone())?;
            outcome_artefacts.push(Artefact::new(path, "audio/wav", "stimulus"));
        }
    }
    let channels = play(inst, &case, stimulus);
    let (frames, n) = (channels.first().map_or(0, Vec::len), channels.len());
    write_wav(&out, case.sample_rate, channels)?;
    let text = format!(
        "wrote {} ({n} ch, {frames} frames at {} Hz){}",
        out.display(),
        case.sample_rate,
        warnings
            .iter()
            .map(|w| format!("\n  warning: {w}"))
            .collect::<String>()
    );
    let mut outcome = Outcome::ok(
        json!({ "out": out, "frames": frames, "channels": n, "latency": latency, "warnings": warnings }),
        text,
    )?
    .with(Artefact::new(out, "audio/wav", "reference"));
    for a in outcome_artefacts {
        outcome = outcome.with(a);
    }
    Ok(outcome)
}

pub const COMPARE: CommandInfo = CommandInfo {
    id: "compat.compare",
    title: "Null a bounce against the reference",
    summary: "Null a host's bounce against the reference, aligned by the latency, within the case's budget",
    description: "Read the reference (from `compat reference`) and a host's bounce of the same case. The bounce's \
                  frame i is lined up with the reference's i + offset, the offset searched a block either side \
                  of the case's latency (a host that compensates latency bounces it out), and the residual is \
                  measured: its peak and RMS, and its RMS against the reference's. It fails when the residual \
                  is over the case's budget, or when the bounce's channels, rate or length do not match. \
                  --out writes the diff as JSON; --residual writes half a second of the residual around its \
                  peak, as evidence.",
    inputs: &[
        Field::positional("reference", Kind::String, "The reference WAV"),
        Field::positional("bounce", Kind::String, "The host's bounce WAV"),
        CASE_FILE,
        Field::flag("out", Kind::String, "Write the diff here (JSON)"),
        Field::flag("residual", Kind::String, "Write the residual around its peak here (mono WAV)"),
    ],
    outputs: &[
        Field::flag("pass", Kind::Bool, "The residual is within budget").required(),
        Field::flag("reasons", Kind::Strings, "Why it failed").required(),
        Field::flag("offset", Kind::Integer, "Bounce frame i lines up with reference frame i + offset").required(),
        Field::flag("residual_peak_dbfs", Kind::Number, "The residual's peak, dBFS").required(),
        Field::flag("residual_rms_dbfs", Kind::Number, "The residual's RMS, dBFS").required(),
        Field::flag("residual_db", Kind::Number, "The residual's RMS against the reference's, dB").required(),
        Field::flag("budget", Kind::Json, "The case's budget").required(),
        Field::flag("warnings", Kind::Strings, "What may make the verdict misleading").required(),
    ],
    long_running: true,
};

fn read_wav(path: &Path) -> Result<wav::Audio, CommandError> {
    wav::read(path).map_err(|e| CommandError::from_error(&e))
}

pub fn compare(input: &Input, cx: &mut Context<'_>) -> Result<Outcome, CommandError> {
    let case = read_case(&input.path("case").unwrap_or_default())?;
    let path = |name| input.path(name).unwrap_or_default();
    let (reference, bounce) = (read_wav(&path("reference"))?, read_wav(&path("bounce"))?);
    cx.progress(0.0, None, "aligning".to_string());
    let mut diff = null::compare(&case, &reference.channels, &bounce.channels);
    for (what, audio) in [("reference", &reference), ("bounce", &bounce)] {
        if f64::from(audio.sample_rate) != case.sample_rate {
            diff.pass = false;
            diff.reasons.push(format!(
                "the {what} is at {} Hz, the case {} Hz",
                audio.sample_rate, case.sample_rate
            ));
        }
    }
    let mut artefacts = Vec::new();
    if let Some(p) = input.path("residual") {
        if diff.frames_compared > 0 {
            let frames = (case.sample_rate / 2.0) as usize;
            let residual = null::excerpt(&reference.channels, &bounce.channels, &diff, frames);
            write_wav(&p, case.sample_rate, vec![residual])?;
            artefacts.push(Artefact::new(p, "audio/wav", "residual"));
        }
    }
    if let Some(p) = input.path("out") {
        write_json(&p, &diff)?;
        artefacts.push(Artefact::new(p, "application/json", "diff"));
    }
    let text = format!(
        "{}: offset {} (latency {}), residual peak {:.1} dBFS, rms {:.1} dBFS, {:.1} dB under the reference{}",
        if diff.pass { "pass" } else { "FAIL" },
        diff.offset,
        diff.latency,
        diff.residual_peak_dbfs,
        diff.residual_rms_dbfs,
        -diff.residual_db,
        diff.reasons
            .iter()
            .chain(&diff.warnings)
            .map(|r| format!("\n  {r}"))
            .collect::<String>()
    );
    let mut outcome = Outcome::ok(&diff, text)?.failed_if(!diff.pass);
    for a in artefacts {
        outcome = outcome.with(a);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests;
