//! What the chat window shows: the conversation as items (your messages,
//! the assistant's text, its tool calls with their results, errors), and
//! the events a provider's worker sends to grow it.

use serde_json::Value;

/// From a provider's worker to the window, as the reply streams in.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// More of the assistant's text.
    Text(String),
    /// The assistant called a tool; `args` is a one-line summary.
    ToolCall {
        id: String,
        name: String,
        args: String,
    },
    ToolResult {
        id: String,
        output: String,
        error: bool,
    },
    /// Claude Code's session, to `--resume` on the next message.
    Session(String),
    /// An API provider's whole conversation after a finished turn, in its
    /// own message format (sent with the next message).
    History(Vec<Value>),
    /// The turn finished; what it cost, if the provider says.
    Done {
        cost: Option<f64>,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User(String),
    Assistant(String),
    Tool {
        id: String,
        name: String,
        args: String,
        result: Option<String>,
        error: bool,
    },
    Error(String),
    /// A quiet line: a turn's cost, a provider switch.
    Note(String),
}

/// The conversation so far as the model remembers it: Claude Code keeps
/// its own (a session to resume), the APIs are sent theirs each turn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thread {
    pub session: Option<String>,
    pub messages: Vec<Value>,
}

/// Grow the transcript (and the thread) by one event.
pub fn apply(items: &mut Vec<Item>, thread: &mut Thread, e: Event) {
    match e {
        Event::Text(t) => match items.last_mut() {
            Some(Item::Assistant(s)) => s.push_str(&t),
            _ => items.push(Item::Assistant(t)),
        },
        Event::ToolCall { id, name, args } => items.push(Item::Tool {
            id,
            name,
            args,
            result: None,
            error: false,
        }),
        Event::ToolResult { id, output, error } => {
            let call = items
                .iter_mut()
                .rev()
                .find(|i| matches!(i, Item::Tool { id: t, .. } if *t == id));
            if let Some(Item::Tool {
                result, error: e, ..
            }) = call
            {
                *result = Some(output);
                *e = error;
            }
        }
        Event::Session(s) => thread.session = Some(s),
        Event::History(m) => thread.messages = m,
        Event::Done { cost: Some(c) } => items.push(Item::Note(format!("${c:.3}"))),
        Event::Done { cost: None } => {}
        Event::Error(e) => items.push(Item::Error(e)),
    }
}

/// A tool call's arguments in one short line: the shell command, the
/// file, the Bloom request, else the JSON itself.
pub fn summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str);
    let line = match name {
        "bloom" => {
            let q = s("query")
                .filter(|q| !q.is_empty())
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            format!(
                "{} {}{q}",
                s("method").unwrap_or("GET"),
                s("path").unwrap_or("/")
            )
        }
        "bloom_script" => {
            let prefix = if input
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "script (dry-run): "
            } else {
                "script: "
            };
            format!("{prefix}{}", s("code").unwrap_or("").trim())
        }
        _ => [
            "command",
            "file_path",
            "pattern",
            "path",
            "url",
            "description",
        ]
        .iter()
        .find_map(|k| s(k))
        .map(str::to_string)
        .unwrap_or_else(|| input.to_string()),
    };
    clip(line.lines().next().unwrap_or(""), 120)
}

/// At most `n` characters, with … when cut.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_streams_into_one_message_and_results_find_their_call() {
        let (mut items, mut thread) = (vec![Item::User("hi".into())], Thread::default());
        for e in [
            Event::Text("Hel".into()),
            Event::Text("lo".into()),
            Event::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                args: "curl -s …".into(),
            },
            Event::ToolResult {
                id: "t1".into(),
                output: "{}".into(),
                error: false,
            },
            Event::Text("Done".into()),
            Event::Session("s-1".into()),
        ] {
            apply(&mut items, &mut thread, e);
        }
        assert_eq!(items[1], Item::Assistant("Hello".into()));
        assert!(matches!(&items[2], Item::Tool { result: Some(r), .. } if r == "{}"));
        assert_eq!(items[3], Item::Assistant("Done".into()));
        assert_eq!(thread.session.as_deref(), Some("s-1"));
    }

    #[test]
    fn summaries_pick_the_telling_argument() {
        assert_eq!(
            summary(
                "Bash",
                &json!({"command": "curl -s http://127.0.0.1:7350/api/state\nmore"})
            ),
            "curl -s http://127.0.0.1:7350/api/state"
        );
        assert_eq!(
            summary("bloom", &json!({"method": "POST", "path": "/api/play"})),
            "POST /api/play"
        );
        assert_eq!(
            summary(
                "bloom",
                &json!({"method": "GET", "path": "/api/plugin", "query": "uid=3"})
            ),
            "GET /api/plugin?uid=3"
        );
        assert_eq!(summary("Other", &json!({"a": 1})), r#"{"a":1}"#);
    }
}
