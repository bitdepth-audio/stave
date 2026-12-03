//! API keys in the macOS Keychain (service "Bitdepth Bloom", account =
//! the provider's id), through `/usr/bin/security`. Saving goes through
//! `security -i` with the command on its stdin, so the key never appears
//! on a command line. Call these off the UI thread: Keychain may ask.

use std::io::Write;
use std::process::{Command, Stdio};

const SECURITY: &str = "/usr/bin/security";
pub const SERVICE: &str = "Bitdepth Bloom";

/// A word for `security -i`'s command line: quoted, `\` and `"` escaped.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn save(account: &str, key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("the key is empty".into());
    }
    if key.contains(['\n', '\r']) || account.contains(['\n', '\r']) {
        return Err("a key is one line".into());
    }
    let mut child = Command::new(SECURITY)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {SECURITY}: {e}"))?;
    if let Some(mut i) = child.stdin.take() {
        writeln!(
            i,
            "add-generic-password -U -s {} -a {} -w {}",
            quote(SERVICE),
            quote(account),
            quote(key)
        )
        .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr);
    if out.status.success() && err.trim().is_empty() {
        Ok(())
    } else {
        Err(format!("Keychain did not save the key: {}", err.trim()))
    }
}

/// The saved key, if there is one.
pub fn load(account: &str) -> Option<String> {
    let out = Command::new(SECURITY)
        .args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let k = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !k.is_empty()).then_some(k)
}

pub fn remove(account: &str) -> Result<(), String> {
    let out = Command::new(SECURITY)
        .args(["delete-generic-password", "-s", SERVICE, "-a", account])
        .output()
        .map_err(|e| e.to_string())?;
    // Nothing to remove is fine.
    if out.status.success() || out.status.code() == Some(44) {
        Ok(())
    } else {
        Err(format!(
            "Keychain did not remove the key: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// A key as the window shows it: dots and its last four characters.
pub fn mask(key: &str) -> String {
    let n = key.chars().count();
    let tail: String = key.chars().skip(n.saturating_sub(4)).collect();
    if n <= 8 {
        "••••••••".into()
    } else {
        format!("••••••••{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_masked_and_quoted() {
        assert_eq!(mask("sk-ant-api03-abcdefWXYZ"), "••••••••WXYZ");
        assert_eq!(mask("short"), "••••••••");
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
    }
}
