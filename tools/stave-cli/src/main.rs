//! `stave` — the stave tool. Every command lives in `stave-tools`' registry;
//! this binary picks a layer:
//!
//! ```text
//! stave <command> …    the CLI layer (stave_tools::cli)
//! stave mcp            the MCP layer on stdin/stdout (stave_tools::mcp)
//! stave play …         the GUI layer: stave-play, beside this binary or on PATH
//! ```
//!
//! The voicing modules (null tests, blessed takes, program material) still
//! lives in stave-play; `voicing` registers its headless modes as commands
//! that run it, so they are CLI commands and MCP tools too.

use std::io::Write;
use std::process::ExitCode;

mod voicing;

fn registry() -> stave_tools::Registry {
    let mut r = stave_tools::registry();
    voicing::register(&mut r);
    r
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|a| a == "preset" || a == "presets")
    {
        return match preset_command(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("stave {}: {e}", args[0]);
                ExitCode::from(3)
            }
        };
    }
    if args.first().map(String::as_str) == Some("play") {
        return match voicing::play(&args[1..]) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("stave play: {e}");
                ExitCode::from(3)
            }
        };
    }
    // stdout is the data channel (--json, JSON-RPC); plugins print to
    // stderr from here on.
    let Some(mut out) = stave_tools::stdout::reserve() else {
        eprintln!("stave: could not reserve stdout");
        return ExitCode::from(3);
    };
    if args.first().map(String::as_str) == Some("mcp") {
        if args.len() > 1 && !matches!(args[1].as_str(), "-h" | "--help") {
            eprintln!("stave mcp: takes no arguments (an MCP client starts it and speaks JSON-RPC on stdin/stdout)");
            return ExitCode::from(stave_tools::cli::USAGE_EXIT);
        }
        if args.len() > 1 {
            let _ = writeln!(
                out,
                "stave mcp — serve every stave command as an MCP tool over stdio (JSON-RPC 2.0, one message per line).\n\n\
                 Register it with an MCP client, e.g. `claude mcp add stave -- stave mcp`.\n\
                 Tools: {}",
                registry().commands().map(|c| c.info().tool_name()).collect::<Vec<_>>().join(", ")
            );
            return ExitCode::SUCCESS;
        }
        let stdin = std::io::stdin();
        return match stave_tools::mcp::serve(registry(), stdin.lock(), Box::new(out)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("stave mcp: {e}");
                ExitCode::from(3)
            }
        };
    }
    let code = stave_tools::cli::run(&registry(), &args, &mut out, &mut std::io::stderr());
    ExitCode::from(code)
}

fn preset_command(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use stave_host::{config::HostConfig, instance::Instance, plugin::LoadedPlugin};
    use std::path::Path;
    match args {
        [cmd, op, bundle, path] if cmd == "preset" && (op == "save" || op == "load") => {
            let mut plugin = LoadedPlugin::open(Path::new(bundle), HostConfig::default())?;
            if op == "save" { plugin.save_preset(path)?; } else { plugin.load_preset(path)?; }
            Ok(())
        }
        [cmd, op, bundle, dir] if cmd == "presets" && op == "export" => {
            let mut plugin = LoadedPlugin::open(Path::new(bundle), HostConfig::default())?;
            let programs = plugin.params().into_iter().find(|p| p.program).ok_or("plugin has no program parameter")?;
            for (index, name) in programs.step_names.iter().enumerate() {
                plugin.set_param(&programs.name, index as f64)?;
                let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
                let path = Path::new(dir).join("Bitdepth").join(&plugin.info().class.name).join(format!("{clean}.vstpreset"));
                std::fs::create_dir_all(path.parent().ok_or("invalid export path")?)?;
                plugin.save_preset(path)?;
            }
            Ok(())
        }
        _ => Err("usage: stave preset save|load <bundle.vst3> <file.vstpreset> | stave presets export <bundle.vst3> <dir>".into()),
    }
}
