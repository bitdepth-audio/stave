//! `bitdepth` — the Bitdepth DAW.
//!
//! * `bitdepth [open] [--buffer N] [--port N] [--headless] [--no-audio] [--profile DIR] [--project DIR]`
//!   — the studio (and its local API, on port 7350; `--port 0` takes a
//!   free port and the line `Bloom engine API at http://127.0.0.1:PORT`,
//!   printed once the API answers, says which). `--headless` runs without a window;
//!   `--no-audio` without an audio device (silent; offline renders work);
//!   `--profile` keeps settings apart from the window's; `--project` opens
//!   that folder (a new project if it is empty or missing).
//! * `bitdepth devices [--json]` — audio devices, defaults marked.
//! * `bitdepth script [FILE | - | --eval CODE | --schema] [--dry-run] [--port N] [--project DIR] [--args JSON] [--json]`
//!   — run a sandboxed JavaScript script against the live Bloom API (or an offline `--project` folder).
//!
//! On Windows this is a GUI-subsystem program (no console window when it
//! is double-clicked) that prints to the terminal it was started from;
//! cmd and PowerShell do not wait for such a program (`console.rs` has
//! what that means and how to wait).

#![cfg_attr(windows, windows_subsystem = "windows")]

use bitdepth_daw::{
    api, app, bundled_plugins, crash, device, export, projects, run_loop, script, studio,
};

use std::process::ExitCode;

fn usage() -> &'static str {
    "bitdepth — Bloom, the Bitdepth DAW\n\n\
     usage:\n  \
     bitdepth open [--buffer N] [--port N] [--headless]   the studio (and its local API)\n    \
                   [--no-audio] [--profile DIR] [--project DIR]\n  \
     bitdepth devices [--json]\n  \
     bitdepth script [FILE | - | --eval CODE | --schema]  run a sandboxed JS script\n    \
                     [--dry-run] [--port N] [--project DIR] [--args JSON] [--json]\n\n\
     --port 0 takes a free port; the line \"Bloom engine API at http://127.0.0.1:PORT\",\n\
     printed once the API answers, says which.\n"
}

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let at = self.rest.iter().position(|a| a == name);
        at.map(|i| self.rest.remove(i)).is_some()
    }
    fn value(&mut self, name: &str) -> Result<Option<String>, String> {
        let Some(i) = self.rest.iter().position(|a| a == name) else {
            return Ok(None);
        };
        if i + 1 >= self.rest.len() {
            return Err(format!("{name} needs a value"));
        }
        let v = self.rest.remove(i + 1);
        self.rest.remove(i);
        Ok(Some(v))
    }
    fn done(&self) -> Result<(), String> {
        match self.rest.first() {
            Some(a) => Err(format!("unexpected argument `{a}`")),
            None => Ok(()),
        }
    }
}

fn run() -> Result<(), String> {
    let mut all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().is_some_and(|a| a == "--help" || a == "-h") {
        print!("{}", usage());
        return Ok(());
    }
    // No command (as when launched from Finder or the Dock): open the studio.
    if all.is_empty() {
        all.push("open".into());
    }
    let cmd = all.remove(0);
    let mut a = Args { rest: all };
    let json = a.flag("--json");
    match cmd.as_str() {
        "devices" => {
            a.done()?;
            let list = bitdepth_coreaudio::devices().map_err(|e| e.to_string())?;
            for d in &list {
                let def = match (d.is_default_input, d.is_default_output) {
                    (true, true) => " (default in+out)",
                    (true, false) => " (default in)",
                    (false, true) => " (default out)",
                    _ => "",
                };
                if json {
                    println!(
                        "{}",
                        serde_json::json!({"name": d.name, "uid": d.uid, "inputs": d.input_channels, "outputs": d.output_channels, "sample_rate": d.nominal_sample_rate, "default_input": d.is_default_input, "default_output": d.is_default_output})
                    );
                } else {
                    println!(
                        "{}{def} — {} in / {} out, {} Hz",
                        d.name, d.input_channels, d.output_channels, d.nominal_sample_rate
                    );
                }
            }
            Ok(())
        }
        "open" => {
            let port = a
                .value("--port")?
                .map(|v| {
                    v.parse::<u16>()
                        .map_err(|_| "--port needs a number from 0 to 65535".to_string())
                })
                .transpose()?
                .unwrap_or(7350);
            let buffer = a
                .value("--buffer")?
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| "--buffer needs a number".to_string())
                })
                .transpose()?;
            let headless = a.flag("--headless");
            let no_audio = a.flag("--no-audio");
            let profile = a.value("--profile")?.map(std::path::PathBuf::from);
            let project = a.value("--project")?.map(std::path::PathBuf::from);
            a.done()?;
            if let Some(dir) = profile {
                projects::set_profile(dir);
            }
            if no_audio {
                device::use_no_audio();
            }
            let listener = api::listen(port)?;
            crash::install();
            // Render spools a crashed run left in the temp folder.
            export::sweep();
            // The Bitdepth plugins inside the app, installed (or updated) for this user.
            match bundled_plugins::install() {
                Ok(0) => {}
                Ok(n) => println!("installed {n} Bitdepth plugins"),
                Err(e) => eprintln!("could not install the Bitdepth plugins: {e}"),
            }
            match bundled_plugins::install_presets() {
                Ok(0) => {}
                Ok(n) => println!("installed {n} Bitdepth factory presets"),
                Err(e) => eprintln!("could not install the Bitdepth factory presets: {e}"),
            }
            // Before loading marks this run running: did the last one crash?
            let crashed = crash::last_crash(
                &crash::dir(),
                crash::crashed_since(),
                &crash::native_reports(),
            );
            let st = studio::load(buffer, project)?;
            let api = api::serve(&st, listener)?;
            println!("{}", api::announcement(&api));
            if headless {
                loop {
                    studio::poll(&st);
                    run_loop::service(std::time::Duration::from_millis(100));
                }
            }
            app::run(st, api, crashed)
        }
        "script" => run_script_cli(&mut a, json),
        other => Err(format!("unknown command `{other}`\n\n{}", usage())),
    }
}

fn run_script_cli(a: &mut Args, json_out: bool) -> Result<(), String> {
    use std::io::{Read, Write};
    if a.flag("--schema") {
        a.done()?;
        println!(
            "{}",
            serde_json::to_string_pretty(&script::schema_json()).unwrap_or_default()
        );
        return Ok(());
    }
    let dry_run = a.flag("--dry-run");
    let port: u16 = a
        .value("--port")?
        .map(|s| {
            s.parse::<u16>()
                .map_err(|_| "--port needs a port number".to_string())
        })
        .transpose()?
        .unwrap_or(7350);
    let project = a.value("--project")?.map(std::path::PathBuf::from);
    let eval = match a.value("--eval")? {
        Some(c) => Some(c),
        None => a.value("-e")?,
    };
    let args_val: serde_json::Value = match a.value("--args")? {
        Some(raw) => {
            serde_json::from_str(&raw).map_err(|e| format!("--args must be valid JSON: {e}"))?
        }
        None => serde_json::json!({}),
    };
    let max_steps = a
        .value("--max-steps")?
        .map(|s| {
            s.parse::<usize>()
                .map_err(|_| "--max-steps needs an integer".to_string())
        })
        .transpose()?;
    let timeout_ms = a
        .value("--timeout-ms")?
        .map(|s| {
            s.parse::<u64>()
                .map_err(|_| "--timeout-ms needs an integer".to_string())
        })
        .transpose()?;
    let file_arg = if !a.rest.is_empty() && !a.rest[0].starts_with("--") {
        Some(a.rest.remove(0))
    } else {
        None
    };
    a.done()?;

    let code = match (eval, file_arg.as_deref()) {
        (Some(c), None) => c,
        (None, Some("-")) => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("could not read stdin: {e}"))?;
            buf
        }
        (None, Some(path)) => {
            std::fs::read_to_string(path).map_err(|e| format!("could not read `{path}`: {e}"))?
        }
        (Some(_), Some(_)) => {
            return Err("pass either --eval CODE or a script file, not both".into())
        }
        (None, None) => {
            return Err(
                "script needs a file path, `-` for stdin, `--eval CODE`, or `--schema`".into(),
            )
        }
    };

    let mut limits = script::Limits::default();
    if let Some(ms) = max_steps {
        limits.max_steps = ms;
    }
    if let Some(tms) = timeout_ms {
        limits.timeout = std::time::Duration::from_millis(tms);
    }

    let response_val: serde_json::Value = if let Some(dir) = project {
        let st = studio::script::open_offline(dir)?;
        let req = script::ScriptRequest {
            code,
            dry_run,
            args: args_val,
            limits,
        };
        let out = script::run(&st, req).map_err(|e| e.to_string())?;
        if !dry_run && out.committed {
            studio::script::save_offline(&st)?;
        }
        serde_json::to_value(&out).unwrap_or_default()
    } else {
        let payload = serde_json::json!({
            "code": code,
            "dry_run": dry_run,
            "args": args_val,
            "max_steps": limits.max_steps,
            "timeout_ms": limits.timeout.as_millis() as u64,
        })
        .to_string();
        let mut conn = std::net::TcpStream::connect(("127.0.0.1", port))
            .map_err(|e| format!("could not connect to Bloom on 127.0.0.1:{port} (is Bloom open, or pass --project DIR?): {e}"))?;
        let head = format!(
            "POST /api/script HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        conn.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
        let mut raw = String::new();
        conn.read_to_string(&mut raw).map_err(|e| e.to_string())?;
        let (headers, body) = raw
            .split_once("\r\n\r\n")
            .ok_or("invalid HTTP response from Bloom")?;
        let status: u16 = headers
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(500);
        let parsed: serde_json::Value =
            serde_json::from_str(body).map_err(|e| format!("invalid JSON from Bloom: {e}"))?;
        if status != 200 {
            return Err(parsed
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(body)
                .to_string());
        }
        parsed
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&response_val).unwrap_or_default()
        );
    } else {
        for line in response_val["logs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            println!("{line}");
        }
        let mut_count = response_val["mutations"].as_array().map_or(0, Vec::len);
        let ms = response_val["stats"]["duration_ms"].as_f64().unwrap_or(0.0);
        if dry_run {
            eprintln!(
                "dry-run: {mut_count} mutations validated in {ms:.2} ms (no changes applied)"
            );
        } else if response_val["committed"] == true {
            eprintln!("committed {mut_count} mutations in {ms:.2} ms");
        }
        if !response_val["result"].is_null() {
            println!(
                "{}",
                serde_json::to_string_pretty(&response_val["result"]).unwrap_or_default()
            );
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    bitdepth_daw::console::attach();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
