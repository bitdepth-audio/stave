//! `bitdepth` — the Bitdepth DAW.
//!
//! * `bitdepth [open] [--buffer N] [--port N] [--headless] [--no-audio] [--profile DIR] [--project DIR]`
//!   — the studio (and its local API). `--headless` runs without a window;
//!   `--no-audio` without an audio device (silent; offline renders work);
//!   `--profile` keeps settings apart from the window's; `--project` opens
//!   that folder (a new project if it is empty or missing).
//! * `bitdepth devices [--json]` — audio devices, defaults marked.

mod about;
#[cfg(test)]
mod alloc_guard;
mod api;
mod api_notes;
mod app;
mod arrange;
mod audio_clip;
mod automation;
mod browser;
mod bundled_plugins;
mod capture_window;
mod channel_strip;
#[cfg(test)]
mod channel_strip_test;
mod chat;
mod crash;
mod develop;
mod device;
mod dock;
mod export;
mod finder;
mod fonts;
mod graph;
mod keys;
mod media;
mod menubar;
mod midi_prefs;
mod mixer;
mod models;
mod note_expr;
mod offline;
mod piano;
mod piano_expr;
mod plugin_blurbs;
mod plugins;
mod prefs;
mod processors;
mod projects;
mod quit;
mod rig;
mod safe_mode;
mod session;
mod settings;
mod settings_file;
mod settings_midi;
mod studio;
mod theme;
mod topbar;
mod update;

use std::process::ExitCode;

fn usage() -> &'static str {
    "bitdepth — Bloom, the Bitdepth DAW\n\n\
     usage:\n  \
     bitdepth open [--buffer N] [--port N] [--headless]   the studio (and its local API)\n    \
                   [--no-audio] [--profile DIR] [--project DIR]\n  \
     bitdepth devices [--json]\n"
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
            let num = |v: Option<String>, flag: &str, default: u32| -> Result<u32, String> {
                v.map(|s| s.parse().map_err(|_| format!("{flag} needs a number")))
                    .transpose()
                    .map(|v| v.unwrap_or(default))
            };
            let port = num(a.value("--port")?, "--port", 7350)? as u16;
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
            // Before loading marks this run running: did the last one crash?
            let crashed = crash::last_crash(
                &crash::dir(),
                crash::crashed_since(),
                &crash::native_reports(),
            );
            let st = studio::load(buffer, project)?;
            let api = api::serve(&st, listener)?;
            println!("Bloom engine API at {api}");
            if headless {
                loop {
                    studio::poll(&st);
                    plugins::service_run_loop(std::time::Duration::from_millis(100));
                }
            }
            app::run(st, api, crashed)
        }
        other => Err(format!("unknown command `{other}`\n\n{}", usage())),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
