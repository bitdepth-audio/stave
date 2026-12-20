//! The connection to Bloom: attach to the one listening on the port, or
//! start a headless one (see `launch.rs`) on the first call that needs
//! it; API errors come back as their message.

use std::path::PathBuf;

use serde_json::Value;

use crate::http::{self, Failure};
use crate::launch::{self, Launch, Started};

/// Where to find or start Bloom.
#[derive(Clone, Debug)]
pub struct Options {
    /// The port the Bloom app (or another headless one) listens on.
    pub port: u16,
    /// The port a Bloom this server starts listens on.
    pub launch_port: u16,
    /// Only attach; never start one.
    pub attach: bool,
    pub launch: Launch,
}

/// Which Bloom calls go to.
pub enum Link {
    /// Not connected yet.
    None,
    /// One that was already running.
    Attached { port: u16 },
    /// One this server started (and stops on exit).
    Started { port: u16, started: Started },
}

pub struct Bloom {
    pub options: Options,
    pub link: Link,
}

/// What the API answered, as JSON (text answers become a JSON string).
fn decode(reply: http::Reply) -> Result<Value, String> {
    let json = serde_json::from_str::<Value>(&reply.body);
    match (reply.status, json) {
        (200, Ok(v)) => Ok(v),
        (200, Err(_)) => Ok(Value::String(reply.body)),
        (_, Ok(v)) if v.get("error").and_then(Value::as_str).is_some() => {
            Err(v["error"].as_str().unwrap_or_default().to_string())
        }
        (404, _) => Err("Bloom does not know that request (is it an older version?)".into()),
        (s, _) => Err(format!("Bloom answered {s}: {}", reply.body.trim())),
    }
}

impl Bloom {
    pub fn new(options: Options) -> Bloom {
        Bloom {
            options,
            link: Link::None,
        }
    }

    /// The port calls go to, once connected.
    pub fn port(&self) -> Option<u16> {
        match &self.link {
            Link::None => None,
            Link::Attached { port } | Link::Started { port, .. } => Some(*port),
        }
    }

    /// The scratch project a started Bloom opened with.
    pub fn scratch(&self) -> Option<PathBuf> {
        match &self.link {
            Link::Started { started, .. } => Some(started.scratch.clone()),
            _ => None,
        }
    }

    /// Whether a Bloom (any) answers `/api/state` on `port`.
    fn answers(port: u16) -> bool {
        http::request(port, "GET", "/api/state").is_ok_and(|r| {
            r.status == 200
                && serde_json::from_str::<Value>(&r.body).is_ok_and(|v| v.get("tracks").is_some())
        })
    }

    /// Connect: the Bloom on the port, else (unless `--attach`) one already
    /// on the launch port, else a new headless one there.
    pub fn connect(&mut self) -> Result<u16, String> {
        if let Link::Started { started, .. } = &mut self.link {
            if let Ok(Some(status)) = started.child.try_wait() {
                eprintln!("bloom-mcp: the headless Bloom exited ({status}); starting another");
                self.link = Link::None;
            }
        }
        if let Some(p) = self.port() {
            return Ok(p);
        }
        let o = self.options.clone();
        if Self::answers(o.port) {
            self.link = Link::Attached { port: o.port };
            return Ok(o.port);
        }
        if o.attach {
            return Err(format!("no Bloom is listening on port {} (open Bloom, or drop --attach to let this server start one headless)", o.port));
        }
        if o.launch_port != o.port && Self::answers(o.launch_port) {
            self.link = Link::Attached {
                port: o.launch_port,
            };
            return Ok(o.launch_port);
        }
        let started = launch::start(&o.launch, o.launch_port, || Self::answers(o.launch_port))?;
        self.link = Link::Started {
            port: o.launch_port,
            started,
        };
        Ok(o.launch_port)
    }

    /// Send a request, connecting first; a Bloom that went away is
    /// reconnected (or restarted) once.
    fn send(&mut self, method: &str, target: &str, body: Option<&[u8]>) -> Result<Value, String> {
        for attempt in 0..2 {
            let port = self.connect()?;
            let reply = match body {
                Some(b) => http::request_body(port, method, target, "application/json", b),
                None => http::request(port, method, target),
            };
            match reply {
                Ok(r) => return decode(r),
                Err(Failure::Refused) if attempt == 0 => {
                    if matches!(self.link, Link::Attached { .. }) {
                        self.link = Link::None;
                    }
                }
                Err(Failure::Refused) => {
                    return Err(format!("Bloom stopped answering on port {port}"))
                }
                Err(Failure::Other(e)) => return Err(e),
            }
        }
        unreachable!("the second attempt returns")
    }

    pub fn get(&mut self, path: &str) -> Result<Value, String> {
        self.send("GET", path, None)
    }

    pub fn post(&mut self, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        self.send("POST", &http::target(path, query), None)
    }

    pub fn post_json(
        &mut self,
        path: &str,
        query: &[(&str, String)],
        body: &Value,
    ) -> Result<Value, String> {
        let raw = body.to_string();
        self.send("POST", &http::target(path, query), Some(raw.as_bytes()))
    }

    /// The session as `/api/state` gives it.
    pub fn state(&mut self) -> Result<Value, String> {
        self.get("/api/state")
    }

    /// Stop the Bloom this server started (one it attached to is left alone).
    pub fn shutdown(&mut self) {
        if let Link::Started { started, .. } = &mut self.link {
            eprintln!(
                "bloom-mcp: stopping the headless Bloom (pid {})",
                started.child.id()
            );
            launch::stop(&mut started.child);
        }
        self.link = Link::None;
    }
}

impl Drop for Bloom {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> http::Reply {
        http::Reply {
            status,
            body: body.into(),
        }
    }

    #[test]
    fn api_errors_become_their_message() {
        assert_eq!(
            decode(reply(409, r#"{"error":"no such track"}"#)).unwrap_err(),
            "no such track"
        );
        assert!(decode(reply(404, "not found"))
            .unwrap_err()
            .contains("does not know"));
        assert_eq!(decode(reply(200, r#"{"a":1}"#)).unwrap()["a"], 1);
        assert_eq!(decode(reply(200, "plain")).unwrap(), "plain");
    }
}
