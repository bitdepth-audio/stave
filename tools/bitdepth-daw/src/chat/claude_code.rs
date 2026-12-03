//! The Claude Code provider: the user's own `claude` CLI, signed in as
//! they are, with their settings, run once per message in print mode
//! (`-p`, stream-json, partial messages) in the project's folder, resuming
//! the session on follow-ups. It controls Bloom with curl (allowed by
//! `--allowedTools`), told how in the appended system prompt.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::Value;

use super::bloom_tool::{self, Via};
use super::job::{Out, Request, Stop};
use super::transcript::{clip, summary, Event};

pub const DEFAULT_TOOLS: &str = "Bash(curl:*) Read Glob Grep";

/// The most of a tool's result kept for the transcript.
const SHOWN_RESULT: usize = 4_000;

/// The login shell's PATH (an app started from Finder gets only the
/// system's), read once.
fn login_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        let out = Command::new("/bin/zsh")
            .args(["-lc", "printf %s \"$PATH\""])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !p.is_empty()).then_some(p)
    })
    .as_deref()
}

/// The `claude` binary: the configured path, else where the installers
/// put it, else wherever the login shell finds it.
pub fn binary(configured: &str) -> Result<PathBuf, String> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(shellexpand_home(configured));
        return if p.is_file() {
            Ok(p)
        } else {
            Err(format!(
                "Claude Code is not at {} (the path set in the providers panel).",
                p.display()
            ))
        };
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if let Some(p) = [
        home.join(".local/bin/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    {
        return Ok(p);
    }
    let out = Command::new("/bin/zsh")
        .args(["-lc", "command -v claude"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && Path::new(&found).is_file() {
        Ok(PathBuf::from(found))
    } else {
        Err("Claude Code was not found on this Mac. Install it (claude.com/claude-code), or set the path to `claude` in the providers panel (the gear).".into())
    }
}

/// `~/x` → `$HOME/x`.
fn shellexpand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}

/// The CLI's arguments. The message itself goes on stdin (so one that
/// starts with `-` is never read as a flag).
pub fn args(session: Option<&str>, model: &str, tools: &str, system: &str) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
    ]
    .map(String::from)
    .to_vec();
    if let Some(s) = session {
        a.extend(["--resume".into(), s.into()]);
    }
    if !model.trim().is_empty() {
        a.extend(["--model".into(), model.trim().into()]);
    }
    if !tools.trim().is_empty() {
        a.extend(["--allowedTools".into(), tools.trim().into()]);
    }
    a.extend(["--append-system-prompt".into(), system.into()]);
    a
}

/// Reads stream-json lines into transcript events.
#[derive(Default)]
pub struct Parser {
    /// Text arrived as deltas since the current message started, so the
    /// whole message's text (which follows) is not shown twice.
    streamed: bool,
    /// The final `result` line came.
    pub finished: bool,
}

impl Parser {
    pub fn line(&mut self, line: &str) -> Vec<Event> {
        let Some(v) = super::stream::json_line(line) else {
            return Vec::new();
        };
        let s = |k: &str| v.get(k).and_then(Value::as_str);
        // A subagent's own work stays inside its tool call.
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return Vec::new();
        }
        match s("type") {
            Some("system") if s("subtype") == Some("init") => s("session_id")
                .map(|id| vec![Event::Session(id.into())])
                .unwrap_or_default(),
            Some("stream_event") => {
                let e = &v["event"];
                match e["type"].as_str() {
                    Some("message_start") => {
                        self.streamed = false;
                        Vec::new()
                    }
                    Some("content_block_delta") if e["delta"]["type"] == "text_delta" => {
                        self.streamed = true;
                        e["delta"]["text"]
                            .as_str()
                            .map(|t| vec![Event::Text(t.into())])
                            .unwrap_or_default()
                    }
                    _ => Vec::new(),
                }
            }
            Some("assistant") => {
                let blocks = v["message"]["content"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                blocks
                    .iter()
                    .filter_map(|b| match b["type"].as_str() {
                        Some("text") if !self.streamed => b["text"]
                            .as_str()
                            .filter(|t| !t.is_empty())
                            .map(|t| Event::Text(t.into())),
                        Some("tool_use") => {
                            let name = b["name"].as_str().unwrap_or("tool").to_string();
                            Some(Event::ToolCall {
                                id: b["id"].as_str().unwrap_or("").into(),
                                args: summary(&name, &b["input"]),
                                name,
                            })
                        }
                        _ => None,
                    })
                    .collect()
            }
            Some("user") => {
                let blocks = v["message"]["content"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                blocks
                    .iter()
                    .filter(|b| b["type"] == "tool_result")
                    .map(|b| Event::ToolResult {
                        id: b["tool_use_id"].as_str().unwrap_or("").into(),
                        output: clip(&result_text(&b["content"]), SHOWN_RESULT),
                        error: b["is_error"].as_bool().unwrap_or(false),
                    })
                    .collect()
            }
            Some("result") => {
                self.finished = true;
                let mut out: Vec<Event> = s("session_id")
                    .map(|id| vec![Event::Session(id.into())])
                    .unwrap_or_default();
                if v["is_error"].as_bool().unwrap_or(false) {
                    let why = s("result")
                        .filter(|r| !r.is_empty())
                        .or(s("subtype"))
                        .unwrap_or("Claude Code stopped with an error");
                    out.push(Event::Error(format!("Claude Code: {why}")));
                }
                out.push(Event::Done {
                    cost: v["total_cost_usd"].as_f64(),
                });
                out
            }
            _ => Vec::new(),
        }
    }
}

/// A tool result's content: a string, or text blocks.
fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Settings for one run.
pub struct Config {
    pub binary: String,
    pub model: String,
    pub allowed_tools: String,
}

pub fn run(req: &Request, cfg: &Config, out: &Out, stop: &Stop) {
    if let Err(e) = attempt(req, cfg, out, stop) {
        out.send(Event::Error(e));
    }
}

fn attempt(req: &Request, cfg: &Config, out: &Out, stop: &Stop) -> Result<(), String> {
    let bin = binary(&cfg.binary)?;
    let system = bloom_tool::system_prompt(&req.api, &bloom_tool::help(&req.api), Via::Curl);
    let mut cmd = Command::new(&bin);
    cmd.args(args(
        req.thread.session.as_deref(),
        &cfg.model,
        &cfg.allowed_tools,
        &system,
    ));
    if req.cwd.is_dir() {
        cmd.current_dir(&req.cwd);
    }
    if let Some(p) = login_path() {
        cmd.env("PATH", p);
    }
    // Started from inside a Claude Code session, Bloom's own must not look nested.
    cmd.env_remove("CLAUDECODE");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start Claude Code ({}): {e}", bin.display()))?;
    if let Some(mut i) = child.stdin.take() {
        i.write_all(req.text.as_bytes())
            .map_err(|e| format!("Could not send the message to Claude Code: {e}"))?;
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    stop.hold(child);
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let mut p = Parser::default();
    if let Some(o) = stdout {
        for l in BufReader::new(o).lines() {
            let Ok(l) = l else { break };
            for e in p.line(&l) {
                out.send(e);
            }
        }
    }
    let status = stop.release();
    let errs = errs.join().unwrap_or_default();
    if stop.stopped() || p.finished {
        return Ok(());
    }
    let tail: Vec<&str> = errs.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = tail[tail.len().saturating_sub(4)..].join("\n");
    Err(match status {
        Some(s) if s.success() => "Claude Code ended without an answer.".into(),
        _ if tail.contains("--resume") || tail.contains("No conversation found") => {
            format!("Claude Code could not resume the conversation; press New chat. ({tail})")
        }
        _ if tail.is_empty() => "Claude Code stopped with an error.".into(),
        _ => format!("Claude Code stopped with an error: {tail}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(lines: &[&str]) -> (Vec<Event>, Parser) {
        let mut p = Parser::default();
        let events = lines.iter().flat_map(|l| p.line(l)).collect();
        (events, p)
    }

    #[test]
    fn a_streamed_answer_is_shown_once_with_its_session_and_cost() {
        // Lines as `claude -p --output-format stream-json --verbose --include-partial-messages` prints them.
        let (events, p) = feed(&[
            r#"{"type":"system","subtype":"hook_started","session_id":"s1"}"#,
            r#"{"type":"system","subtype":"init","cwd":"/x","session_id":"s1","tools":["Bash"]}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"role":"assistant","content":[]}},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"Hello"}]},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"message_stop"},"session_id":"s1","parent_tool_use_id":null}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}"#,
            r#"{"duration_ms":1003,"session_id":"s1","total_cost_usd":0.0029,"is_error":false,"subtype":"success","result":"Hello","type":"result"}"#,
        ]);
        assert_eq!(
            events,
            vec![
                Event::Session("s1".into()),
                Event::Text("Hel".into()),
                Event::Text("lo".into()),
                Event::Session("s1".into()),
                Event::Done { cost: Some(0.0029) }
            ]
        );
        assert!(p.finished);
    }

    #[test]
    fn tool_calls_and_their_results_come_through_compactly() {
        let (events, _) = feed(&[
            r#"{"type":"stream_event","event":{"type":"message_start","message":{}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"comm"}},"parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"curl -s http://127.0.0.1:7350/api/state","description":"Read state"}}]},"parent_tool_use_id":null}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"tu1","type":"tool_result","content":"{\"busy\":\"\"}","is_error":false}]},"parent_tool_use_id":null}"#,
            r#"{"type":"user","message":{"content":[{"tool_use_id":"tu2","type":"tool_result","content":[{"type":"text","text":"denied"}],"is_error":true}]},"parent_tool_use_id":null}"#,
            // A subagent's inner steps are not the conversation's.
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"inner"}]},"parent_tool_use_id":"tu9"}"#,
        ]);
        assert_eq!(
            events,
            vec![
                Event::ToolCall {
                    id: "tu1".into(),
                    name: "Bash".into(),
                    args: "curl -s http://127.0.0.1:7350/api/state".into()
                },
                Event::ToolResult {
                    id: "tu1".into(),
                    output: "{\"busy\":\"\"}".into(),
                    error: false
                },
                Event::ToolResult {
                    id: "tu2".into(),
                    output: "denied".into(),
                    error: true
                },
            ]
        );
    }

    #[test]
    fn unstreamed_text_and_errors_still_show() {
        let (events, _) = feed(&[
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Whole"}]},"parent_tool_use_id":null}"#,
            r#"{"type":"result","subtype":"error_max_turns","is_error":true,"session_id":"s2"}"#,
        ]);
        assert_eq!(
            events,
            vec![
                Event::Text("Whole".into()),
                Event::Session("s2".into()),
                Event::Error("Claude Code: error_max_turns".into()),
                Event::Done { cost: None }
            ]
        );
    }

    #[test]
    fn follow_ups_resume_and_settings_become_flags() {
        let a = args(Some("s1"), "sonnet", DEFAULT_TOOLS, "SYS");
        let at = |f: &str| a.iter().position(|x| x == f).map(|i| a[i + 1].as_str());
        assert_eq!(
            &a[..5],
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages"
            ]
        );
        assert_eq!(at("--resume"), Some("s1"));
        assert_eq!(at("--model"), Some("sonnet"));
        assert_eq!(at("--allowedTools"), Some("Bash(curl:*) Read Glob Grep"));
        assert_eq!(at("--append-system-prompt"), Some("SYS"));
        let fresh = args(None, "", "", "SYS");
        assert!(!fresh
            .iter()
            .any(|x| x == "--resume" || x == "--model" || x == "--allowedTools"));
    }

    #[test]
    fn a_configured_path_that_is_not_there_is_said_plainly() {
        let e = binary("/nonexistent/claude").unwrap_err();
        assert!(e.contains("/nonexistent/claude"), "{e}");
    }
}
