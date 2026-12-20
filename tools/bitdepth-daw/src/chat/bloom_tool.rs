//! What lets a model work the session: Bloom's local HTTP API (api.rs).
//! The API providers get it as one tool, `bloom` {method, path, query};
//! Claude Code reaches it with curl. Both are told what it is in the
//! system prompt, with the API's own help (GET / on it), read at send time.

use serde_json::{json, Value};

use super::curl;

pub const NAME: &str = "bloom";
pub const SCRIPT_NAME: &str = "bloom_script";

const DESCRIPTION: &str = "Call Bloom's local HTTP API to read or change the open session (tracks, mixer, transport, plugins, clips, MIDI, automation, export). GET reads, POST changes. Returns the response body (JSON, or an error message).";
const SCRIPT_DESCRIPTION: &str = "Execute a sandboxed JavaScript script against Bloom's DAW object API (`daw`, `Track`, `Clip`, `PluginInsert`, `daw.transport`, `daw.main`, `music`, `args`). All mutations commit atomically as one undo step and roll back completely on error; set `dry_run: true` to preview changes safely.";

/// The most of a response the model is shown (the whole state of a big
/// session would crowd out the conversation).
const MAX_RESULT: usize = 24_000;

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "method": { "type": "string", "enum": ["GET", "POST"] },
            "path": { "type": "string", "description": "The endpoint, e.g. /api/state or /api/mixer" },
            "query": { "type": "string", "description": "The query string without `?`, e.g. track=2&volume=-6" },
            "body": { "type": "string", "description": "Request body: JS source or JSON {code, dry_run, args} for POST /api/script, or JSON ports for POST /api/io" }
        },
        "required": ["method", "path"]
    })
}

fn script_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "code": { "type": "string", "description": "JavaScript source using `daw` (e.g. daw.tracks(), daw.addMidiTrack('Bass'), track.addMidiClip(0, 8, notes), track.automate('volume', [...]), music.chord('C3', 'min7')); `return` a summary value." },
            "dry_run": { "type": "boolean", "description": "When true, validates and runs the script without modifying the session." },
            "args": { "type": "object", "description": "Optional JSON parameters exposed inside the script as `args`." }
        },
        "required": ["code"]
    })
}

/// The tool as the Anthropic Messages API takes it.
pub fn anthropic_tool() -> Value {
    json!({ "name": NAME, "description": DESCRIPTION, "input_schema": schema() })
}

pub fn anthropic_script_tool() -> Value {
    json!({ "name": SCRIPT_NAME, "description": SCRIPT_DESCRIPTION, "input_schema": script_schema() })
}

/// The tool as an OpenAI-compatible chat/completions API takes it.
pub fn openai_tool() -> Value {
    json!({ "type": "function", "function": { "name": NAME, "description": DESCRIPTION, "parameters": schema() } })
}

pub fn openai_script_tool() -> Value {
    json!({ "type": "function", "function": { "name": SCRIPT_NAME, "description": SCRIPT_DESCRIPTION, "parameters": script_schema() } })
}

/// The API's own help text (GET /), or why it could not be read.
pub fn help(api: &str) -> String {
    match curl::call("GET", &format!("{api}/"), None) {
        Ok(t) => t.trim().to_string(),
        Err(e) => format!("(the API's help could not be read: {e})"),
    }
}

/// How the model reaches the API.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Via {
    /// Claude Code: its Bash tool, with curl.
    Curl,
    /// The `bloom` tool.
    Tool,
}

pub fn system_prompt(api: &str, help: &str, via: Via) -> String {
    let how = match via {
        Via::Curl => format!("Use curl through your Bash tool, e.g. `curl -s {api}/api/state` to read the session, `curl -s -X POST '{api}/api/transport?bpm=120'` to change it, or `POST {api}/api/script` (GET `{api}/api/script` for the JS object reference) to run multi-step edits atomically in sandboxed JavaScript. Quote URLs (they contain & and ?). Your working directory is the open project's folder."),
        Via::Tool => "Use `bloom` (GET/POST endpoints like /api/state or /api/script) or `bloom_script` (sandboxed JavaScript over `daw`, `Track`, `Clip`, `PluginInsert`, `daw.transport`, `daw.main`, `music` — atomic single-undo edits with `dry_run` preview).".to_string(),
    };
    format!(
        "You are running inside Bloom, the Bitdepth DAW on this Mac, as its built-in assistant: the user is typing to you in Bloom's chat window (⌘K) while they work, and may be recording or playing live.\n\n\
         You can see and control the open session through Bloom's local HTTP API at {api}. {how} Read /api/state before changing things so you use real track ids. Do not change the audio device or buffer size, start recording, or delete anything unless asked. Keep answers short and concrete; say what you changed.\n\n\
         The API, as it describes itself:\n{help}"
    )
}

/// `query` safe for a URL: spaces and other stray characters
/// percent-encoded; `=`, `&`, `%` and the API's own punctuation kept.
pub fn encode_query(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~=&%:,+*/!$'()@;|".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The request a tool call asks for: (method, URL, body).
fn request(api: &str, input: &Value) -> Result<(String, String, Option<String>), String> {
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let method = s("method").to_uppercase();
    let method = if method.is_empty() {
        "GET".to_string()
    } else {
        method
    };
    if method != "GET" && method != "POST" {
        return Err(format!("method must be GET or POST, not `{method}`"));
    }
    let path = s("path");
    let (path, inline) = path
        .split_once('?')
        .map_or((path.clone(), String::new()), |(p, q)| {
            (p.to_string(), q.to_string())
        });
    if !path.starts_with('/') || path.contains("..") || path.contains(char::is_whitespace) {
        return Err(format!(
            "path must be an API path like /api/state, not `{path}`"
        ));
    }
    let query = [inline, s("query").trim_start_matches('?').to_string()]
        .into_iter()
        .filter(|q| !q.is_empty())
        .collect::<Vec<_>>()
        .join("&");
    let url = if query.is_empty() {
        format!("{api}{path}")
    } else {
        format!("{api}{path}?{}", encode_query(&query))
    };
    let body = Some(s("body")).filter(|b| !b.is_empty());
    Ok((method, url, body))
}

/// Run a `bloom` tool call: (what to show the model, whether it failed).
pub fn call(api: &str, input: &Value) -> (String, bool) {
    let r = request(api, input).and_then(|(m, url, body)| curl::call(&m, &url, body.as_deref()));
    format_reply(r)
}

/// Run a `bloom_script` tool call against `POST /api/script`.
pub fn call_script(api: &str, input: &Value) -> (String, bool) {
    let Some(code) = input
        .get("code")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return ("`code` (JavaScript source) is required".into(), true);
    };
    let payload = json!({
        "code": code,
        "dry_run": input.get("dry_run").and_then(Value::as_bool).unwrap_or(false),
        "args": input.get("args").cloned().unwrap_or_else(|| json!({})),
    })
    .to_string();
    format_reply(curl::call(
        "POST",
        &format!("{api}/api/script"),
        Some(&payload),
    ))
}

fn format_reply(r: Result<String, String>) -> (String, bool) {
    match r {
        Ok(body) if body.chars().count() > MAX_RESULT => (
            format!(
                "{}… (cut at {MAX_RESULT} characters)",
                body.chars().take(MAX_RESULT).collect::<String>()
            ),
            false,
        ),
        Ok(body) if body.trim().is_empty() => ("(empty response)".into(), false),
        Ok(body) => {
            let failed = serde_json::from_str::<Value>(&body)
                .ok()
                .is_some_and(|v| v.get("error").is_some());
            (body, failed)
        }
        Err(e) => (e, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_calls_become_requests_to_the_local_api() {
        let api = "http://127.0.0.1:7350";
        let (m, url, body) = request(
            api,
            &json!({"method": "post", "path": "/api/rename", "query": "track=2&name=Lead Vox"}),
        )
        .unwrap();
        assert_eq!(
            (m.as_str(), url.as_str(), body),
            (
                "POST",
                "http://127.0.0.1:7350/api/rename?track=2&name=Lead%20Vox",
                None
            )
        );
        let (_, url, _) =
            request(api, &json!({"method": "GET", "path": "/api/plugin?uid=4"})).unwrap();
        assert_eq!(url, "http://127.0.0.1:7350/api/plugin?uid=4");
        assert!(request(api, &json!({"method": "DELETE", "path": "/api/state"})).is_err());
        assert!(request(api, &json!({"method": "GET", "path": "http://evil/"})).is_err());
        assert!(request(api, &json!({"method": "GET", "path": "/../etc"})).is_err());
    }

    #[test]
    fn the_prompt_names_bloom_the_api_and_its_help() {
        let p = system_prompt(
            "http://127.0.0.1:7350",
            "Bloom engine API: GET /api/state",
            Via::Curl,
        );
        assert!(
            p.contains("inside Bloom")
                && p.contains("http://127.0.0.1:7350/api/state")
                && p.ends_with("Bloom engine API: GET /api/state")
        );
        assert_eq!(anthropic_tool()["name"], "bloom");
        assert_eq!(openai_tool()["function"]["name"], "bloom");
    }
}
