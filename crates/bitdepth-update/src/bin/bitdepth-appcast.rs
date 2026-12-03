//! `bitdepth-appcast add`: put a release's DMG into an appcast (made if
//! missing), with its size and SHA-256. `scripts/ship/appcast.sh` runs it.

use std::path::PathBuf;
use std::process::ExitCode;

use bitdepth_update::{digest, fetch, Appcast, Release};

const USAGE: &str = "usage: bitdepth-appcast add --appcast FILE --dmg FILE --version V --url URL --date YYYY-MM-DD [--minimum-macos V] [--notes FILE]";

fn take(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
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

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.first().map(String::as_str) != Some("add") {
        return Err(USAGE.into());
    }
    args.remove(0);
    let mut need =
        |flag: &str| take(&mut args, flag)?.ok_or_else(|| format!("{flag} is required\n{USAGE}"));
    let (cast_path, dmg, version, url, date) = (
        PathBuf::from(need("--appcast")?),
        PathBuf::from(need("--dmg")?),
        need("--version")?,
        need("--url")?,
        need("--date")?,
    );
    let minimum = take(&mut args, "--minimum-macos")?.unwrap_or_else(|| "11.0".into());
    let notes = take(&mut args, "--notes")?
        .map(|p| std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}")))
        .transpose()?
        .unwrap_or_default();
    if let Some(extra) = args.first() {
        return Err(format!("unexpected argument `{extra}`\n{USAGE}"));
    }
    fetch::allowed(&url)?;
    let mut cast = match std::fs::read(&cast_path) {
        Ok(b) => Appcast::parse(&b)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Appcast::default(),
        Err(e) => return Err(format!("{}: {e}", cast_path.display())),
    };
    let size = std::fs::metadata(&dmg)
        .map_err(|e| format!("{}: {e}", dmg.display()))?
        .len();
    let release = Release {
        version: version.parse()?,
        url,
        sha256: digest::sha256(&dmg)?,
        size,
        minimum_macos: minimum.parse()?,
        notes: notes.trim().to_string(),
        date,
    };
    println!(
        "{} {} ({} bytes, sha256 {})",
        cast_path.display(),
        release.version,
        release.size,
        release.sha256
    );
    cast.add(release);
    let json = serde_json::to_vec_pretty(&cast).map_err(|e| e.to_string())?;
    std::fs::write(&cast_path, json).map_err(|e| format!("{}: {e}", cast_path.display()))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bitdepth-appcast: {e}");
            ExitCode::FAILURE
        }
    }
}
