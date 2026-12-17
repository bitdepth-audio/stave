//! The voices a sentence can be said in, each out of Bloom's process (so
//! speech never goes near the audio engine): macOS `say` by default, or
//! ElevenLabs when its key is in ~/.config/elevenlabs/key and a voice id
//! is set (fetched with curl, played with `afplay`). The key reaches curl
//! on its stdin, never a command line, and is never logged or shown.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::prefs::Prefs;
use super::speaker::Voice;

const SAY: &str = "/usr/bin/say";
const AFPLAY: &str = "/usr/bin/afplay";
const CURL: &str = "/usr/bin/curl";
const ELEVENLABS_MODEL: &str = "eleven_flash_v2_5";
/// How often a running voice checks for a hush.
const POLL: Duration = Duration::from_millis(15);

/// Where the ElevenLabs key is kept: ~/.config/elevenlabs/key.
pub fn key_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/elevenlabs/key"))
}

/// The voice a sentence is said in. Not `Debug`: it holds a key.
pub enum Engine {
    System { voice: String },
    ElevenLabs { voice: String, key: String },
}

impl Engine {
    /// ElevenLabs when a voice id is set and `key_file` holds a key, else
    /// the macOS voice.
    pub fn choose(prefs: &Prefs, key_file: Option<&Path>) -> Engine {
        let voice = prefs.elevenlabs_voice.trim();
        let key = (!voice.is_empty())
            .then(|| key_file.and_then(|f| std::fs::read_to_string(f).ok()))
            .flatten()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        match key {
            Some(key) => Engine::ElevenLabs {
                voice: voice.to_string(),
                key,
            },
            None => Engine::System {
                voice: prefs.system_voice.trim().to_string(),
            },
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Engine::System { .. } => "macOS",
            Engine::ElevenLabs { .. } => "ElevenLabs",
        }
    }
}

/// `say`, ElevenLabs through curl and `afplay`.
pub struct MacVoice;

impl Voice for MacVoice {
    fn say(&self, text: &str, prefs: &Prefs, hushed: &dyn Fn() -> bool) -> Result<(), String> {
        match Engine::choose(prefs, key_path().as_deref()) {
            Engine::System { voice } => system(text, &voice, hushed),
            Engine::ElevenLabs { voice, key } => {
                elevenlabs(text, &voice, &key, hushed).or_else(|e| {
                    // Still said, in the Mac's voice; the reason is shown.
                    let said = system(text, prefs.system_voice.trim(), hushed);
                    said.and(Err(format!("ElevenLabs: {e} (said in the macOS voice)")))
                })
            }
        }
    }
}

fn system(text: &str, voice: &str, hushed: &dyn Fn() -> bool) -> Result<(), String> {
    let mut c = crate::console::quiet(SAY);
    if !voice.is_empty() {
        c.args(["-v", voice]);
    }
    // The text on stdin: a sentence starting with "-" is not an option.
    c.args(["-f", "-"]);
    run(c, Some(text.as_bytes()), hushed)
}

fn elevenlabs(text: &str, voice: &str, key: &str, hushed: &dyn Fn() -> bool) -> Result<(), String> {
    if voice.is_empty() || !voice.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("`{voice}` is not a voice id"));
    }
    let audio = TempAudio::new();
    let headers = [
        ("xi-api-key".to_string(), key.to_string()),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "audio/mpeg".to_string()),
    ];
    let body = serde_json::json!({ "text": text, "model_id": ELEVENLABS_MODEL }).to_string();
    let mut c = crate::console::quiet(CURL);
    c.args([
        "-sS",
        "--fail",
        "--connect-timeout",
        "5",
        "--max-time",
        "30",
    ])
    .args(["-K", "-", "-o"])
    .arg(&audio.0)
    .arg("--data-binary")
    .arg(&body)
    .arg(format!(
        "https://api.elevenlabs.io/v1/text-to-speech/{voice}/stream?output_format=mp3_44100_128"
    ));
    run(
        c,
        Some(crate::chat::curl::config(&headers).as_bytes()),
        hushed,
    )?;
    if hushed() {
        return Ok(());
    }
    let mut play = crate::console::quiet(AFPLAY);
    play.arg(&audio.0);
    run(play, None, hushed)
}

/// Run `c` (with `stdin` written to it) to the end, or kill it as soon as
/// `hushed()`; its stderr is the error when it fails.
fn run(mut c: Command, stdin: Option<&[u8]>, hushed: &dyn Fn() -> bool) -> Result<(), String> {
    let program = c.get_program().to_string_lossy().into_owned();
    let mut child = c
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    if let (Some(bytes), Some(mut i)) = (stdin, child.stdin.take()) {
        let _ = i.write_all(bytes);
    }
    loop {
        if hushed() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut e, &mut err);
                }
                let err = err.trim();
                return Err(if err.is_empty() {
                    format!("{program} failed ({status})")
                } else {
                    err.to_string()
                });
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(e) => return Err(format!("{program}: {e}")),
        }
    }
}

/// A file for one sentence's audio, removed when dropped.
struct TempAudio(PathBuf);

impl TempAudio {
    fn new() -> TempAudio {
        static N: AtomicU64 = AtomicU64::new(0);
        TempAudio(std::env::temp_dir().join(format!(
            "bloom-speech-{}-{}.mp3",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )))
    }
}

impl Drop for TempAudio {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevenlabs_needs_both_a_voice_id_and_a_key() {
        let dir = std::env::temp_dir().join(format!("bloom-speech-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("key");
        std::fs::write(&key, "  sk_test \n").unwrap();
        let mut prefs = Prefs::default();
        assert_eq!(
            Engine::choose(&prefs, Some(&key)).name(),
            "macOS",
            "no voice id"
        );
        prefs.elevenlabs_voice = "abc123".into();
        match Engine::choose(&prefs, Some(&key)) {
            Engine::ElevenLabs { voice, key } => {
                assert_eq!((voice.as_str(), key.as_str()), ("abc123", "sk_test"))
            }
            Engine::System { .. } => panic!("the key and a voice id: ElevenLabs"),
        }
        assert_eq!(
            Engine::choose(&prefs, Some(&dir.join("missing"))).name(),
            "macOS"
        );
        std::fs::write(&key, "\n").unwrap();
        assert_eq!(
            Engine::choose(&prefs, Some(&key)).name(),
            "macOS",
            "empty key"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hush_kills_the_voice_and_a_failure_says_why() {
        let started = crate::Instant::now();
        let mut c = Command::new("sleep");
        c.arg("5");
        let since = crate::Instant::now();
        run(c, None, &|| since.elapsed() > Duration::from_millis(50)).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "killed, not waited out"
        );
        let mut c = Command::new("sh");
        c.args(["-c", "echo nope >&2; exit 3"]);
        assert_eq!(run(c, None, &|| false).unwrap_err(), "nope");
        assert!(elevenlabs("hi", "../x", "k", &|| false)
            .unwrap_err()
            .contains("not a voice id"));
    }
}
