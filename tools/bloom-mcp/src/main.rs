//! `bloom-mcp` — Bloom's MCP server. AI assistants (Claude Code, Claude
//! Desktop, any MCP client) build, arrange, mix and render Bloom projects
//! through it, over stdio.
//!
//! It drives Bloom's local HTTP API (`tools/bitdepth-daw/src/api.rs`):
//! the Bloom app if it is open, else a headless Bloom it starts itself
//! (no window, no audio device, its own settings folder) and stops when
//! the client closes it. See `docs/mcp.md`.

mod bloom;
mod http;
mod launch;
mod notes;
mod rpc;
mod server;
mod sketch;
mod tools;

use std::path::PathBuf;
use std::process::ExitCode;

use bloom::{Bloom, Options};
use launch::Launch;

const USAGE: &str = "bloom-mcp — Bloom's MCP server (stdio)

usage: bloom-mcp [--port N] [--launch-port N] [--attach] [--bloom PATH] [--profile DIR] [--with-audio]
       bloom-mcp --print-config

  --port N         where the Bloom app listens (default 7350); used when it is open
  --launch-port N  where a headless Bloom started by this server listens (default 7351)
  --attach         only use a running Bloom; never start one
  --bloom PATH     the Bloom binary to start (default: the app this ships in,
                   /Applications/Bloom.app, then a development build)
  --profile DIR    the headless Bloom's settings folder
                   (default: Headless in Bloom's settings folder)
  --with-audio     let the headless Bloom open the Mac's audio device (default: none)
  --print-config   print the settings that add this server to Claude Desktop and Claude Code
";

fn value(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| a == flag) else {
        return Ok(None);
    };
    if i + 1 >= args.len() {
        return Err(format!("{flag} needs a value"));
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Ok(Some(v))
}

fn flag(args: &mut Vec<String>, flag: &str) -> bool {
    args.iter()
        .position(|a| a == flag)
        .map(|i| args.remove(i))
        .is_some()
}

fn port(v: Option<String>, flag: &str, default: u16) -> Result<u16, String> {
    v.map(|s| s.parse().map_err(|_| format!("{flag} needs a port number")))
        .transpose()
        .map(|p| p.unwrap_or(default))
}

/// The JSON and command that add this server to Claude Desktop and Claude Code.
fn config(exe: &str) -> String {
    let desktop = serde_json::json!({ "mcpServers": { "bloom": { "command": exe, "args": [] } } });
    format!(
        "Claude Code:\n  claude mcp add bloom -- '{exe}'\n\nClaude Desktop (Settings → Developer → Edit Config, merge into claude_desktop_config.json):\n{}\n",
        serde_json::to_string_pretty(&desktop).unwrap_or_default()
    )
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if flag(&mut args, "--help") || flag(&mut args, "-h") {
        print!("{USAGE}");
        return Ok(());
    }
    if flag(&mut args, "--version") {
        println!("bloom-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if flag(&mut args, "--print-config") {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        print!("{}", config(&exe.display().to_string()));
        return Ok(());
    }
    let p = port(value(&mut args, "--port")?, "--port", 7350)?;
    let launch_port = port(value(&mut args, "--launch-port")?, "--launch-port", 7351)?;
    let attach = flag(&mut args, "--attach");
    let binary = value(&mut args, "--bloom")?.map(PathBuf::from);
    let profile = value(&mut args, "--profile")?.map(PathBuf::from);
    let audio = flag(&mut args, "--with-audio");
    if let Some(a) = args.first() {
        return Err(format!("unexpected argument `{a}`\n\n{USAGE}"));
    }
    launch::stop_on_signals();
    let bloom = Bloom::new(Options {
        port: p,
        launch_port,
        attach,
        launch: Launch {
            binary,
            profile,
            audio,
        },
    });
    let mut server = server::Server { bloom };
    let stdin = std::io::stdin();
    let r = server
        .serve(stdin.lock(), std::io::stdout().lock())
        .map_err(|e| format!("stdio: {e}"));
    // The client closed the server: stop the Bloom it started (if any).
    server.bloom.shutdown();
    r
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bloom-mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_names_this_binary_for_both_clients() {
        let c = config("/Applications/Bloom.app/Contents/MacOS/bloom-mcp");
        assert!(c.contains(
            "claude mcp add bloom -- '/Applications/Bloom.app/Contents/MacOS/bloom-mcp'"
        ));
        assert!(c.contains("\"command\": \"/Applications/Bloom.app/Contents/MacOS/bloom-mcp\""));
    }

    #[test]
    fn flags_parse() {
        let mut a: Vec<String> = ["--port", "7399", "--attach"].map(String::from).to_vec();
        assert_eq!(
            port(value(&mut a, "--port").unwrap(), "--port", 1),
            Ok(7399)
        );
        assert!(flag(&mut a, "--attach"));
        assert!(a.is_empty());
        assert!(port(Some("x".into()), "--port", 1).is_err());
    }
}
