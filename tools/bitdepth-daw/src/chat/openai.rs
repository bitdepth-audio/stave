//! The OpenAI-compatible provider: any `/chat/completions` API that
//! streams (OpenAI, Ollama at http://localhost:11434/v1, LM Studio,
//! OpenRouter), with the `bloom` tool as a function. Tool calls stream in
//! pieces by index; once a turn ends with calls, they run against Bloom's
//! API and the conversation goes round again.

use serde_json::{json, Value};

use super::bloom_tool::{self, Via};
use super::job::{Out, Request, Stop};
use super::stream::{error_message, failed_reply, sse_data};
use super::transcript::{clip, summary, Event};
use super::{curl, keychain};

const SHOWN_RESULT: usize = 4_000;

/// Base URLs offered when adding one: (label, URL).
pub const PRESETS: &[(&str, &str)] = &[
    ("OpenAI", "https://api.openai.com/v1"),
    ("Ollama", "http://localhost:11434/v1"),
    ("LM Studio", "http://localhost:1234/v1"),
    ("OpenRouter", "https://openrouter.ai/api/v1"),
];

#[derive(Debug, Default, PartialEq)]
struct Call {
    id: String,
    name: String,
    args: String,
}

/// One streamed assistant message, assembled from its chunks.
#[derive(Default)]
pub struct Turn {
    pub text: String,
    calls: Vec<Call>,
    pub finish: Option<String>,
    pub error: Option<String>,
    /// A chunk came: the request was accepted.
    pub started: bool,
}

impl Turn {
    /// One `data:` payload; returns the text to show now.
    pub fn feed(&mut self, data: &str) -> Vec<Event> {
        if data.trim() == "[DONE]" {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        if v.get("error").is_some() {
            self.error = error_message(data);
            return Vec::new();
        }
        self.started = true;
        let c = &v["choices"][0];
        if let Some(f) = c["finish_reason"].as_str() {
            self.finish = Some(f.into());
        }
        let d = &c["delta"];
        for tc in d["tool_calls"].as_array().into_iter().flatten() {
            // No index (some servers): a named call is a new one, else more of the last.
            let fresh = if tc["function"]["name"].is_string() {
                self.calls.len()
            } else {
                self.calls.len().saturating_sub(1)
            };
            let i = tc["index"].as_u64().map_or(fresh, |i| i as usize);
            if self.calls.len() <= i {
                self.calls.resize_with(i + 1, Call::default);
            }
            let call = &mut self.calls[i];
            if let Some(id) = tc["id"].as_str() {
                call.id = id.into();
            }
            let f = &tc["function"];
            call.name.push_str(f["name"].as_str().unwrap_or(""));
            // Some servers send the arguments whole, as an object.
            match &f["arguments"] {
                Value::String(s) => call.args.push_str(s),
                Value::Null => {}
                other => call.args.push_str(&other.to_string()),
            }
        }
        match d["content"].as_str() {
            Some(t) if !t.is_empty() => {
                self.text.push_str(t);
                vec![Event::Text(t.into())]
            }
            _ => Vec::new(),
        }
    }

    /// The tool calls: (id, name, arguments), ids made up where the server gave none.
    pub fn tool_calls(&self) -> Vec<(String, String, String)> {
        self.calls
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.name.is_empty())
            .map(|(i, c)| {
                (
                    if c.id.is_empty() {
                        format!("call_{i}")
                    } else {
                        c.id.clone()
                    },
                    c.name.clone(),
                    c.args.clone(),
                )
            })
            .collect()
    }

    /// The assistant's message, to send back.
    pub fn message(&self) -> Value {
        let calls = self.tool_calls();
        let mut m = json!({"role": "assistant", "content": if self.text.is_empty() && !calls.is_empty() { Value::Null } else { Value::String(self.text.clone()) }});
        if !calls.is_empty() {
            m["tool_calls"] = calls.iter().map(|(id, name, args)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})).collect();
        }
        m
    }
}

pub struct Config {
    pub base_url: String,
    pub model: String,
    /// The Keychain account that may hold its key (the provider's id).
    pub account: String,
}

pub fn url(base: &str) -> String {
    format!("{}/chat/completions", base.trim().trim_end_matches('/'))
}

pub fn run(req: &Request, cfg: &Config, out: &Out, stop: &Stop) {
    if let Err(e) = attempt(req, cfg, out, stop) {
        out.send(Event::Error(e));
    }
}

fn attempt(req: &Request, cfg: &Config, out: &Out, stop: &Stop) -> Result<(), String> {
    if cfg.base_url.trim().is_empty() || cfg.model.trim().is_empty() {
        return Err("This provider needs a base URL and a model. Set them in the providers panel (the gear).".into());
    }
    let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
    // Local servers (Ollama, LM Studio) take no key.
    if let Some(k) = keychain::load(&cfg.account) {
        headers.push(("authorization".into(), format!("Bearer {k}")));
    }
    let system = json!({"role": "system", "content": bloom_tool::system_prompt(&req.api, &bloom_tool::help(&req.api), Via::Tool)});
    let mut messages = req.thread.messages.clone();
    messages.push(json!({"role": "user", "content": req.text}));
    let url = url(&cfg.base_url);
    for _ in 0..super::anthropic::MAX_ROUNDS {
        let all: Vec<&Value> = std::iter::once(&system).chain(messages.iter()).collect();
        let body = json!({"model": cfg.model.trim(), "messages": all, "tools": [bloom_tool::openai_tool(), bloom_tool::openai_script_tool()], "stream": true});
        let mut turn = Turn::default();
        let mut raw = String::new();
        curl::stream(
            &url,
            &headers,
            body.to_string().as_bytes(),
            stop,
            |l| match sse_data(l) {
                Some(d) => turn.feed(d).into_iter().for_each(|e| out.send(e)),
                None => raw.push_str(l),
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
        messages.push(turn.message());
        let calls = turn.tool_calls();
        if calls.is_empty() {
            if turn.finish.as_deref() == Some("length") {
                out.send(Event::Error(
                    "The reply hit the length limit and was cut off.".into(),
                ));
            }
            out.send(Event::History(messages));
            out.send(Event::Done { cost: None });
            return Ok(());
        }
        for (id, name, args) in calls {
            let input: Value = serde_json::from_str(&args).unwrap_or_else(|_| json!({}));
            out.send(Event::ToolCall {
                id: id.clone(),
                name: name.clone(),
                args: summary(&name, &input),
            });
            let (text, error) = match name.as_str() {
                bloom_tool::NAME => bloom_tool::call(&req.api, &input),
                bloom_tool::SCRIPT_NAME => bloom_tool::call_script(&req.api, &input),
                _ => (
                    format!("there is no tool `{name}`; use `bloom` or `bloom_script`"),
                    true,
                ),
            };
            out.send(Event::ToolResult {
                id: id.clone(),
                output: clip(&text, SHOWN_RESULT),
                error,
            });
            messages.push(json!({"role": "tool", "tool_call_id": id, "content": text}));
            if stop.stopped() {
                return Ok(());
            }
        }
    }
    Err(format!(
        "Stopped after {} rounds of tool calls.",
        super::anthropic::MAX_ROUNDS
    ))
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
    fn text_streams_and_tool_calls_assemble_by_index() {
        let mut t = Turn::default();
        let events = feed(
            &mut t,
            r#"data: {"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{"content":"Checking"},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"bloom","arguments":""}}]},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"method\":\"GET\","}}]},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"bloom","arguments":"{\"method\":\"POST\",\"path\":\"/api/play\"}"}}]},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"path\":\"/api/state\"}"}}]},"finish_reason":null}]}

data: {"id":"c1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}

data: [DONE]
"#,
        );
        assert_eq!(events, vec![Event::Text("Checking".into())]);
        assert_eq!(t.finish.as_deref(), Some("tool_calls"));
        assert_eq!(
            t.tool_calls(),
            vec![
                (
                    "call_a".to_string(),
                    "bloom".to_string(),
                    r#"{"method":"GET","path":"/api/state"}"#.to_string()
                ),
                (
                    "call_b".to_string(),
                    "bloom".to_string(),
                    r#"{"method":"POST","path":"/api/play"}"#.to_string()
                ),
            ]
        );
        let m = t.message();
        assert_eq!(m["content"], "Checking");
        assert_eq!(
            m["tool_calls"][1]["function"]["arguments"],
            r#"{"method":"POST","path":"/api/play"}"#
        );
    }

    #[test]
    fn ollama_style_whole_calls_without_ids_still_run() {
        let mut t = Turn::default();
        feed(
            &mut t,
            r#"data: {"choices":[{"index":0,"delta":{"content":"","tool_calls":[{"function":{"name":"bloom","arguments":{"method":"GET","path":"/api/state"}}}]},"finish_reason":"stop"}]}"#,
        );
        let calls = t.tool_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "call_0");
        assert_eq!(
            serde_json::from_str::<Value>(&calls[0].2).unwrap(),
            json!({"method": "GET", "path": "/api/state"})
        );
        assert_eq!(t.message()["content"], Value::Null);
    }

    #[test]
    fn errors_and_urls() {
        let mut t = Turn::default();
        feed(
            &mut t,
            r#"data: {"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        );
        assert!(t.error.unwrap().starts_with("The API key was refused"));
        assert!(!t.started);
        assert_eq!(
            url("http://localhost:11434/v1/"),
            "http://localhost:11434/v1/chat/completions"
        );
    }
}
