//! JSON-RPC 2.0 framing for MCP's stdio transport: one message per line
//! (newline-delimited JSON, no embedded newlines), requests answered
//! with a result or an error, notifications never answered.

use serde_json::{json, Value};

/// Invalid JSON.
pub const PARSE_ERROR: i64 = -32700;
/// Not a JSON-RPC request.
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

/// One message read from the client.
#[derive(Debug, PartialEq)]
pub enum Message {
    /// Expects an answer with the same id.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// No id: never answered.
    Notification { method: String, params: Value },
    /// An answer to a request of ours (this server sends none) — ignored.
    Response,
}

/// A successful answer.
pub fn result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// An error answer.
pub fn error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// Read one message object. `Err` is the error answer to send back.
pub fn classify(msg: &Value) -> Result<Message, Value> {
    let Some(obj) = msg.as_object() else {
        return Err(error(
            &Value::Null,
            INVALID_REQUEST,
            "a message must be a JSON object",
        ));
    };
    let id = obj.get("id").cloned();
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(error(
            id.as_ref().unwrap_or(&Value::Null),
            INVALID_REQUEST,
            "jsonrpc must be \"2.0\"",
        ));
    }
    let Some(method) = obj.get("method") else {
        return if obj.contains_key("result") || obj.contains_key("error") {
            Ok(Message::Response)
        } else {
            Err(error(
                id.as_ref().unwrap_or(&Value::Null),
                INVALID_REQUEST,
                "a request needs a method",
            ))
        };
    };
    let Some(method) = method.as_str().map(str::to_string) else {
        return Err(error(
            id.as_ref().unwrap_or(&Value::Null),
            INVALID_REQUEST,
            "method must be a string",
        ));
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    match id {
        Some(id) if id.is_string() || id.is_number() => Ok(Message::Request { id, method, params }),
        Some(Value::Null) | None => Ok(Message::Notification { method, params }),
        Some(_) => Err(error(
            &Value::Null,
            INVALID_REQUEST,
            "id must be a string or a number",
        )),
    }
}

/// Answer one line: each message it holds (one, or a batch array) goes
/// through `handle`; returns the line to write back, if any.
pub fn answer_line(line: &str, mut handle: impl FnMut(Message) -> Option<Value>) -> Option<String> {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(error(&Value::Null, PARSE_ERROR, format!("parse error: {e}")).to_string())
        }
    };
    let mut one = |m: &Value| match classify(m) {
        Ok(msg) => handle(msg),
        Err(e) => Some(e),
    };
    match &parsed {
        Value::Array(batch) if batch.is_empty() => {
            Some(error(&Value::Null, INVALID_REQUEST, "empty batch").to_string())
        }
        Value::Array(batch) => {
            let out: Vec<Value> = batch.iter().filter_map(&mut one).collect();
            (!out.is_empty()).then(|| Value::Array(out).to_string())
        }
        m => one(m).map(|v| v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo(m: Message) -> Option<Value> {
        match m {
            Message::Request { id, method, .. } => Some(result(&id, json!({ "method": method }))),
            _ => None,
        }
    }

    #[test]
    fn a_request_is_answered_with_its_id() {
        let out = answer_line(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#, echo).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v,
            json!({ "jsonrpc": "2.0", "id": 7, "result": { "method": "ping" } })
        );
        assert!(!out.contains('\n'), "one message per line");
    }

    #[test]
    fn string_ids_survive() {
        let out = answer_line(r#"{"jsonrpc":"2.0","id":"a-1","method":"x"}"#, echo).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["id"], "a-1");
    }

    #[test]
    fn notifications_and_responses_get_no_answer() {
        assert_eq!(
            answer_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                echo
            ),
            None
        );
        assert_eq!(
            answer_line(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#, echo),
            None
        );
    }

    #[test]
    fn bad_input_gets_the_standard_codes() {
        let code = |line: &str| {
            serde_json::from_str::<Value>(&answer_line(line, echo).unwrap()).unwrap()["error"]
                ["code"]
                .as_i64()
                .unwrap()
        };
        assert_eq!(code("{not json"), PARSE_ERROR);
        assert_eq!(
            code(r#"{"id":1,"method":"x"}"#),
            INVALID_REQUEST,
            "jsonrpc missing"
        );
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":1}"#),
            INVALID_REQUEST,
            "method missing"
        );
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":{},"method":"x"}"#),
            INVALID_REQUEST,
            "object id"
        );
        assert_eq!(code("[]"), INVALID_REQUEST);
        assert_eq!(code("42"), INVALID_REQUEST);
    }

    #[test]
    fn batches_answer_each_request() {
        let out = answer_line(r#"[{"jsonrpc":"2.0","id":1,"method":"a"},{"jsonrpc":"2.0","method":"n"},{"jsonrpc":"2.0","id":2,"method":"b"}]"#, echo).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[1]["id"], 2);
    }
}
