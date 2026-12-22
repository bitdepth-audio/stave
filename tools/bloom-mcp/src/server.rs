//! The MCP server: `initialize`, `ping`, `tools/list` and `tools/call`
//! over newline-delimited JSON-RPC on stdio. Calls run one at a time
//! (each is a short request to Bloom, or a render it waits for).

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::bloom::Bloom;
use crate::rpc::{self, Message};
use crate::tools;

/// Protocol versions spoken, newest first.
pub const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const INSTRUCTIONS: &str = "Bloom is Bitdepth's DAW for macOS. These tools build, arrange, mix and render a Bloom project. \
Start with bloom_status (it starts a headless Bloom if none is open), then new_project with a dir. \
Times are in beats (quarter notes) from the song start: beat 0 is bar 1, and in 4/4 bar N starts at beat 4*(N-1). \
For chords, bass and drums use sketch first: a few lines of shorthand, one call. Set the tempo before adding clips. A MIDI track needs an instrument plugin as its first plugin (add_plugin; DLSMusicDevice, Apple's General MIDI synth, is always there). \
Note names use C3 = MIDI 60 (middle C). Tools return ids (track, clip, plugin uid) that later calls take; get_state and describe_arrangement show everything. \
render writes WAV files offline and reports loudness; save_project keeps the work.";

pub struct Server {
    pub bloom: Bloom,
}

/// A tool's answer as MCP content.
fn tool_result(r: Result<Value, String>) -> Value {
    match r {
        Ok(Value::String(s)) => {
            json!({ "content": [{ "type": "text", "text": s }], "isError": false })
        }
        Ok(v) => {
            json!({ "content": [{ "type": "text", "text": v.to_string() }], "isError": false })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

impl Server {
    pub fn handle(&mut self, msg: Message) -> Option<Value> {
        let Message::Request { id, method, params } = msg else {
            return None;
        };
        Some(match method.as_str() {
            "initialize" => {
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(VERSIONS[0]);
                let version = VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .copied()
                    .unwrap_or(VERSIONS[0]);
                rpc::result(
                    &id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": { "name": "bloom", "title": "Bloom (Bitdepth DAW)", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": INSTRUCTIONS,
                    }),
                )
            }
            "ping" => rpc::result(&id, json!({})),
            "tools/list" => rpc::result(
                &id,
                json!({ "tools": tools::all().iter().map(tools::Tool::listing).collect::<Vec<_>>() }),
            ),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                match tools::call(&mut self.bloom, name, &args) {
                    Some(r) => rpc::result(&id, tool_result(r)),
                    None => rpc::error(&id, rpc::INVALID_PARAMS, format!("unknown tool `{name}`")),
                }
            }
            "resources/list" => rpc::result(&id, json!({ "resources": [] })),
            "prompts/list" => rpc::result(&id, json!({ "prompts": [] })),
            other => rpc::error(
                &id,
                rpc::METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            ),
        })
    }

    /// Serve until `input` ends.
    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(out) = rpc::answer_line(&line, |m| self.handle(m)) {
                writeln!(output, "{out}")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bloom::Options;
    use crate::launch::Launch;

    fn server() -> Server {
        // A port nothing listens on, attach only: no Bloom is ever started.
        Server {
            bloom: Bloom::new(Options {
                port: 1,
                launch_port: 1,
                attach: true,
                launch: Launch {
                    binary: None,
                    profile: None,
                    audio: false,
                },
            }),
        }
    }

    fn exchange(lines: &str) -> Vec<Value> {
        let mut out = Vec::new();
        server().serve(lines.as_bytes(), &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn a_session_initializes_lists_and_calls() {
        let replies = exchange(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bloom_status","arguments":{}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope","arguments":{}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":5,"method":"bogus"}"#,
            "\n",
        ));
        assert_eq!(replies.len(), 5, "the notification gets no reply");
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "bloom");
        assert!(replies[1]["result"]["tools"].as_array().unwrap().len() >= 30);
        let status = &replies[2]["result"];
        assert_eq!(
            status["isError"], true,
            "no Bloom on port 1: a tool error, not a protocol error"
        );
        assert!(status["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no Bloom is listening on port 1"));
        assert_eq!(replies[3]["error"]["code"], rpc::INVALID_PARAMS);
        assert_eq!(replies[4]["error"]["code"], rpc::METHOD_NOT_FOUND);
    }

    #[test]
    fn unknown_versions_get_the_newest() {
        let r = exchange("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"1999-01-01\"}}\n");
        assert_eq!(r[0]["result"]["protocolVersion"], VERSIONS[0]);
    }

    #[test]
    fn argument_errors_are_tool_errors() {
        let r = exchange("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"add_track\",\"arguments\":[1]}}\n");
        assert_eq!(r[0]["result"]["isError"], true);
    }
}
