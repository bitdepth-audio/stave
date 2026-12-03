//! Running one of the command-line tools macOS ships.

use std::ffi::OsStr;
use std::process::Command;

/// Run `program` with `args`; its standard output, or an error naming it
/// with what it printed.
pub fn run(program: &str, args: &[&dyn AsRef<OsStr>]) -> Result<Vec<u8>, String> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let out = Command::new(program)
        .args(args.iter().map(|a| a.as_ref()))
        .output()
        .map_err(|e| format!("could not run {name}: {e}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let said = if err.trim().is_empty() {
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    } else {
        err.trim().to_string()
    };
    Err(format!("{name} failed ({}): {said}", out.status))
}

/// `run`, for its output as trimmed text.
pub fn text(program: &str, args: &[&dyn AsRef<OsStr>]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&run(program, args)?)
        .trim()
        .to_string())
}
