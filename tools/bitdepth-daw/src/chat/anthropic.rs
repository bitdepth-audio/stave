//! The Anthropic API provider: the Messages API, streamed (SSE), with the
//! `bloom` tool. A turn that ends in `tool_use` runs the calls against
//! Bloom's API and goes round again with their results.

use serde_json::{json, Value};

use super::bloom_tool::{self, Via};
use super::job::{Out, Request, Stop};
use super::stream::{error_message, failed_reply, sse_data};
use super::transcript::{clip, summary, Event};
use super::{curl, keychain};

pub const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
const URL: &str = "https://api.anthropic.com/v1/messages";
const VERSION: &str = "2023-06-01";
const MAX_TOKENS: u32 = 8192;
/// Tool rounds in one reply before it is cut off.
pub const MAX_ROUNDS: usize = 25;
const SHOWN_RESULT: usize = 4_000;

#[derive(Debug, PartialEq)]
enum Block {
    Text(String),
    Tool {
        id: String,
        name: String,
        json: String,
    },
    Thinking {
        text: String,
        signature: String,
    },
    /// Kept as sent (redacted thinking), to send back unchanged.
    Raw(Value),
}

/// One streamed assistant message, assembled from its events.
#[derive(Default)]
pub struct Turn {
    blocks: Vec<Option<Block>>,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
    /// A `message_start` came: the request was accepted.
    pub started: bool,
}

impl Turn {
    /// One `data:` payload; returns what to show now.
    pub fn feed(&mut self, data: &str) -> Vec<Event> {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        let i = v["index"].as_u64().unwrap_or(0) as usize;
        match v["type"].as_str() {
            Some("message_start") => self.started = true,
            Some("content_block_start") => {
                let b = &v["content_block"];
                let block = match b["type"].as_str() {
                    Some("text") => Block::Text(b["text"].as_str().unwrap_or("").into()),
                    Some("tool_use") => Block::Tool {
                        id: b["id"].as_str().unwrap_or("").into(),
                        name: b["name"].as_str().unwrap_or("").into(),
                        json: String::new(),
                    },
                    Some("thinking") => Block::Thinking {
                        text: String::new(),
                        signature: String::new(),
                    },
                    _ => Block::Raw(b.clone()),
                };
                if self.blocks.len() <= i {
                    self.blocks.resize_with(i + 1, || None);
                }
                self.blocks[i] = Some(block);
            }
            Some("content_block_delta") => {
                let d = &v["delta"];
                let s = |k: &str| d[k].as_str().unwrap_or("");
                match (
                    self.blocks.get_mut(i).and_then(Option::as_mut),
                    d["type"].as_str(),
                ) {
                    (Some(Block::Text(t)), Some("text_delta")) => {
                        t.push_str(s("text"));
                        return vec![Event::Text(s("text").into())];
                    }
                    (Some(Block::Tool { json, .. }), Some("input_json_delta")) => {
                        json.push_str(s("partial_json"))
                    }
                    (Some(Block::Thinking { text, .. }), Some("thinking_delta")) => {
                        text.push_str(s("thinking"))
                    }
                    (Some(Block::Thinking { signature, .. }), Some("signature_delta")) => {
                        signature.push_str(s("signature"))
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                if let Some(Some(Block::Tool { id, name, json })) = self.blocks.get(i) {
                    return vec![Event::ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        args: summary(name, &input(json)),
                    }];
                }
            }
            Some("message_delta") => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(r.into());
                }
            }
            Some("error") => {
                self.error = error_message(data)
                    .or_else(|| Some("The API reported an error mid-reply.".into()))
            }
            _ => {}
        }
        Vec::new()
    }

    /// The message's content, to send back as the assistant's turn (empty
    /// text blocks are refused by the API, so they are left out).
    pub fn content(&self) -> Vec<Value> {
        self.blocks
            .iter()
            .flatten()
            .filter_map(|b| match b {
                Block::Text(t) if t.is_empty() => None,
                Block::Text(t) => Some(json!({"type": "text", "text": t})),
                Block::Tool { id, name, json } => {
                    Some(json!({"type": "tool_use", "id": id, "name": name, "input": input(json)}))
                }
                Block::Thinking { text, signature } => {
                    Some(json!({"type": "thinking", "thinking": text, "signature": signature}))
                }
                Block::Raw(v) => Some(v.clone()),
            })
            .collect()
    }

    /// The tool calls: (id, name, input).
    pub fn tool_uses(&self) -> Vec<(String, String, Value)> {
        self.blocks
            .iter()
            .flatten()
            .filter_map(|b| {
                if let Block::Tool { id, name, json } = b {
                    Some((id.clone(), name.clone(), input(json)))
                } else {
                    None
                }
            })
            .collect()
    }
}

/// A tool call's streamed JSON as a value (an empty object if none came).
fn input(json: &str) -> Value {
    if json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(json).unwrap_or_else(|_| json!({}))
    }
}

pub struct Config {
    pub model: String,
    /// The Keychain account holding its key (the provider's id).
    pub account: String,
}

pub fn run(req: &Request, cfg: &Config, out: &Out, stop: &Stop) {
    if let Err(e) = attempt(req, cfg, out, stop) {
        out.send(Event::Error(e));
    }
}

fn attempt(req: &Request, cfg: &Config, out: &Out, stop: &Stop) -> Result<(), String> {
    let key = keychain::load(&cfg.account)
        .ok_or("No Anthropic API key is saved. Add one in the providers panel (the gear).")?;
    let headers = [
        ("x-api-key".to_string(), key),
        ("anthropic-version".into(), VERSION.into()),
        ("content-type".into(), "application/json".into()),
    ];
    let system = bloom_tool::system_prompt(&req.api, &bloom_tool::help(&req.api), Via::Tool);
    let model = if cfg.model.trim().is_empty() {
        DEFAULT_MODEL
    } else {
        cfg.model.trim()
    };
    let mut messages = req.thread.messages.clone();
    messages.push(json!({"role": "user", "content": req.text}));
    for _ in 0..MAX_ROUNDS {
        let body = json!({"model": model, "max_tokens": MAX_TOKENS, "system": system, "messages": messages, "tools": [bloom_tool::anthropic_tool(), bloom_tool::anthropic_script_tool()], "stream": true});
        let mut turn = Turn::default();
        let mut raw = String::new();
        curl::stream(
            URL,
            &headers,
            body.to_string().as_bytes(),
            stop,
            |l| match sse_data(l) {
                Some(d) => turn.feed(d).into_iter().for_each(|e| out.send(e)),
                None if !l.starts_with("event:") => raw.push_str(l),
                None => {}
            },
        )?;
        if stop.stopped() {
            return Ok(());
        }
        if let Some(e) = turn.error {
            return Err(e);
        }
        if !turn.started {
            return Err(failed_reply(&raw));
        }
        let content = turn.content();
        if !content.is_empty() {
            messages.push(json!({"role": "assistant", "content": content}));
        }
        let calls = turn.tool_uses();
        if turn.stop_reason.as_deref() != Some("tool_use") || calls.is_empty() {
            if turn.stop_reason.as_deref() == Some("max_tokens") {
                out.send(Event::Error(
                    "The reply hit the length limit and was cut off.".into(),
                ));
            }
            out.send(Event::History(messages));
            out.send(Event::Done { cost: None });
            return Ok(());
        }
        let mut results = Vec::new();
        for (id, name, input) in calls {
            let (text, error) = match name.as_str() {
                bloom_tool::SCRIPT_NAME => bloom_tool::call_script(&req.api, &input),
                bloom_tool::NAME => bloom_tool::call(&req.api, &input),
                other => (
                    format!("there is no tool `{other}`; use `bloom` or `bloom_script`"),
                    true,
                ),
            };
            out.send(Event::ToolResult {
                id: id.clone(),
                output: clip(&text, SHOWN_RESULT),
                error,
            });
            results.push(json!({"type": "tool_result", "tool_use_id": id, "content": text, "is_error": error}));
            if stop.stopped() {
                return Ok(());
            }
        }
        messages.push(json!({"role": "user", "content": results}));
    }
    Err(format!("Stopped after {MAX_ROUNDS} rounds of tool calls."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(t: &mut Turn, sse: &str) -> Vec<Event> {
        sse.lines()
            .filter_map(sse_data)
            .flat_map(|d| t.feed(d))
            .collect()
    }

    #[test]
    fn text_streams_and_a_tool_call_assembles_across_chunks() {
        let mut t = Turn::default();
        let events = feed(
            &mut t,
            r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"stop_reason":null}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: ping
data: {"type": "ping"}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Muting "}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"it."}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"bloom","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"method\": \"PO"}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"ST\", \"path\": \"/api/mute\", \"query\": \"track=2\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":40}}

event: message_stop
data: {"type":"message_stop"}
"#,
        );
        assert_eq!(
            events,
            vec![
                Event::Text("Muting ".into()),
                Event::Text("it.".into()),
                Event::ToolCall {
                    id: "toolu_1".into(),
                    name: "bloom".into(),
                    args: "POST /api/mute?track=2".into()
                }
            ]
        );
        assert!(t.started);
        assert_eq!(t.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(
            t.tool_uses(),
            vec![(
                "toolu_1".to_string(),
                "bloom".to_string(),
                json!({"method": "POST", "path": "/api/mute", "query": "track=2"})
            )]
        );
        assert_eq!(
            t.content(),
            vec![
                json!({"type": "text", "text": "Muting it."}),
                json!({"type": "tool_use", "id": "toolu_1", "name": "bloom", "input": {"method": "POST", "path": "/api/mute", "query": "track=2"}})
            ]
        );
    }

    #[test]
    fn thinking_is_kept_to_send_back_and_empty_text_is_dropped() {
        let mut t = Turn::default();
        feed(
            &mut t,
            r#"data: {"type":"message_start","message":{}}
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
        );
        assert_eq!(
            t.content(),
            vec![json!({"type": "thinking", "thinking": "hmm", "signature": "sig"})]
        );
    }

    #[test]
    fn a_mid_stream_error_is_caught() {
        let mut t = Turn::default();
        feed(
            &mut t,
            r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        );
        assert_eq!(
            t.error.as_deref(),
            Some("The API is overloaded right now. Try again in a moment.")
        );
    }
}
