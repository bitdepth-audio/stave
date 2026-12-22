//! The connection to Bloom: attach to the one listening on the port, or
//! start a headless one (see `launch.rs`) on the first call that needs
//! it; API errors come back as their message.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::http::{self, Failure};
use crate::launch::{self, Launch, Started};

/// The longest wait for Bloom's rate limit before trying once more. A
/// longer one is a block: it is reported, not waited out.
const PATIENCE: u64 = 5;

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
    /// The clips `sketch` made, as it left them, by id.
    pub sketched: HashMap<u64, Value>,
    /// The project folder last seen.
    folder: Option<String>,
    /// Bloom went away and another took its place: the project it had open.
    restarted: Option<String>,
}

/// Ask, and ask once more if Bloom says to slow down for a moment. (A
/// request it limits is not run, so asking again never does it twice.)
fn patiently(
    mut ask: impl FnMut() -> Result<http::Reply, Failure>,
    wait: impl FnOnce(Duration),
) -> Result<http::Reply, Failure> {
    let reply = ask()?;
    match reply.retry_after {
        Some(s) if reply.status == 429 && s <= PATIENCE => {
            wait(Duration::from_secs(s.max(1)));
            ask()
        }
        _ => Ok(reply),
    }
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
            sketched: HashMap::new(),
            folder: None,
            restarted: None,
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
        let port = self.link_up()?;
        // Connected before: whatever that Bloom had unsaved is not here.
        if let Some(folder) = self.folder.take() {
            self.restarted = Some(folder);
        }
        Ok(port)
    }

    /// The project Bloom had open when it went away, if another has taken
    /// its place since this was last asked.
    pub fn take_restart(&mut self) -> Option<String> {
        self.restarted.take()
    }

    /// Find a Bloom, or start one.
    fn link_up(&mut self) -> Result<u16, String> {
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
            let reply = patiently(
                || match body {
                    Some(b) => http::request_body(port, method, target, "application/json", b),
                    None => http::request(port, method, target),
                },
                std::thread::sleep,
            );
            match reply {
                Ok(r) => {
                    let v = decode(r)?;
                    if let Some(f) = v["folder"].as_str() {
                        self.folder = Some(f.to_string());
                    }
                    return Ok(v);
                }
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

    /// POST to the Bloom already connected, and to no other: one that
    /// took its place has a different project open.
    pub fn post_json_here(&mut self, path: &str, body: &Value) -> Result<Value, String> {
        let port = self.port().ok_or("not connected to Bloom")?;
        let raw = body.to_string();
        let ask = || http::request_body(port, "POST", path, "application/json", raw.as_bytes());
        match patiently(ask, std::thread::sleep) {
            Ok(r) => decode(r),
            Err(Failure::Refused) => Err(format!("Bloom stopped answering on port {port}")),
            Err(Failure::Other(e)) => Err(e),
        }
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
            retry_after: None,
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

    #[test]
    fn a_short_rate_limit_is_waited_out_once_and_a_block_is_not() {
        let ask = |limits: &[Option<u64>]| {
            let (mut asked, mut waited) = (0, None);
            let last = patiently(
                || {
                    let retry_after = limits.get(asked).copied().flatten();
                    asked += 1;
                    let status = if retry_after.is_some() { 429 } else { 200 };
                    Ok(http::Reply {
                        retry_after,
                        ..reply(status, "")
                    })
                },
                |d| waited = Some(d.as_secs()),
            );
            (last.unwrap().status, asked, waited)
        };
        assert_eq!(ask(&[]), (200, 1, None));
        assert_eq!(ask(&[Some(2)]), (200, 2, Some(2)));
        assert_eq!(ask(&[Some(0)]), (200, 2, Some(1)));
        assert_eq!(ask(&[Some(2), Some(2)]), (429, 2, Some(2)));
        assert_eq!(ask(&[Some(120)]), (429, 1, None));
    }
}
