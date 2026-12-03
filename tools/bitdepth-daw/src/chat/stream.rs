//! Reading replies line by line: Server-Sent Events (the APIs stream
//! `data: {json}` lines) and JSON lines (Claude Code's stream-json), and
//! the error body an API answers with instead of a stream.

use serde_json::Value;

/// The payload of an SSE `data:` line (`None` for `event:`, comments and
/// the blank line between events).
pub fn sse_data(line: &str) -> Option<&str> {
    let rest = line.trim_end_matches(['\r', '\n']).strip_prefix("data:")?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

/// A line of JSON, if it is one.
pub fn json_line(line: &str) -> Option<Value> {
    let t = line.trim();
    if t.starts_with('{') {
        serde_json::from_str(t).ok()
    } else {
        None
    }
}

/// What went wrong, from an API's error body (Anthropic's
/// `{"type":"error","error":{"type","message"}}` or OpenAI's
/// `{"error":{"message"}}`, possibly a bare string), in plain words.
pub fn error_message(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    let e = v.get("error")?;
    let msg = e
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| e.as_str())
        .unwrap_or("unknown error");
    // OpenAI's `code` is the specific one (its `type` is a broad class).
    let kind = e
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| e.get("type").and_then(Value::as_str))
        .unwrap_or("");
    Some(match kind {
        "authentication_error" | "invalid_api_key" => {
            format!("The API key was refused ({msg}). Set it in the providers panel (the gear).")
        }
        "permission_error" => format!("This key may not use that ({msg})."),
        "not_found_error" | "model_not_found" => {
            format!("Not found: {msg}. Check the model name in the providers panel.")
        }
        "rate_limit_error" | "rate_limit_exceeded" => {
            format!("Rate limited: {msg}. Try again in a moment.")
        }
        "overloaded_error" => "The API is overloaded right now. Try again in a moment.".to_string(),
        _ => msg.to_string(),
    })
}

/// A reply that never started streaming: the error it carries, else the
/// start of whatever came back.
pub fn failed_reply(raw: &str) -> String {
    error_message(raw).unwrap_or_else(|| {
        let t = raw.trim();
        if t.is_empty() {
            "The provider sent back nothing.".into()
        } else {
            format!("Unexpected reply: {}", super::transcript::clip(t, 300))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_lines_are_read_and_the_rest_skipped() {
        assert_eq!(sse_data("data: {\"a\":1}\r\n"), Some("{\"a\":1}"));
        assert_eq!(sse_data("data:[DONE]"), Some("[DONE]"));
        assert_eq!(sse_data("event: ping"), None);
        assert_eq!(sse_data(""), None);
        assert!(json_line("  {\"type\":\"x\"}\n").is_some());
        assert!(json_line("not json").is_none());
    }

    #[test]
    fn api_errors_read_in_plain_words() {
        let a = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        assert!(error_message(a)
            .unwrap()
            .starts_with("The API key was refused (invalid x-api-key)"));
        let o = r#"{"error":{"message":"model gpt-x does not exist","type":"invalid_request_error","code":"model_not_found"}}"#;
        assert!(error_message(o).unwrap().contains("Check the model name"));
        assert_eq!(
            error_message(r#"{"error":"boom"}"#).as_deref(),
            Some("boom")
        );
        assert_eq!(failed_reply(""), "The provider sent back nothing.");
    }
}
