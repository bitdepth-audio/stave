//! A minimal HTTP/1.1 client for Bloom's local API (127.0.0.1 only):
//! one request per connection (the API answers `Connection: close`),
//! parameters in the query string, JSON or text bodies back.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// How long a connection attempt may take (the API is local).
const CONNECT: Duration = Duration::from_secs(2);
/// How long an answer may take: an export renders before it answers.
const ANSWER: Duration = Duration::from_secs(30 * 60);

/// What the API answered.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    /// Seconds to wait before asking again (`Retry-After`), when it is too busy.
    pub retry_after: Option<u64>,
}

/// Why a request got no answer.
#[derive(Debug)]
pub enum Failure {
    /// Nothing listens on the port.
    Refused,
    Other(String),
}

/// Percent-encode a query value (everything but unreserved characters).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `path?k=v&…`, values encoded.
pub fn target(path: &str, query: &[(&str, String)]) -> String {
    if query.is_empty() {
        return path.to_string();
    }
    let q: Vec<String> = query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect();
    format!("{path}?{}", q.join("&"))
}

/// Send `method target` to 127.0.0.1:`port`.
pub fn request(port: u16, method: &str, target: &str) -> Result<Reply, Failure> {
    request_body(port, method, target, "text/plain", b"")
}

/// Send `method target` with a request body to 127.0.0.1:`port`.
pub fn request_body(
    port: u16,
    method: &str,
    target: &str,
    content_type: &str,
    body: &[u8],
) -> Result<Reply, Failure> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut conn = TcpStream::connect_timeout(&addr, CONNECT).map_err(|e| match e.kind() {
        std::io::ErrorKind::ConnectionRefused => Failure::Refused,
        _ => Failure::Other(format!("could not reach Bloom on port {port}: {e}")),
    })?;
    conn.set_read_timeout(Some(ANSWER))
        .map_err(|e| Failure::Other(e.to_string()))?;
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    conn.write_all(head.as_bytes())
        .map_err(|e| Failure::Other(format!("could not send to Bloom: {e}")))?;
    if !body.is_empty() {
        conn.write_all(body)
            .map_err(|e| Failure::Other(format!("could not send body to Bloom: {e}")))?;
    }
    let mut raw = Vec::new();
    conn.read_to_end(&mut raw)
        .map_err(|e| Failure::Other(format!("Bloom did not answer: {e}")))?;
    parse(&raw).map_err(Failure::Other)
}

/// Split a raw response into its status and body.
pub fn parse(raw: &[u8]) -> Result<Reply, String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or("Bloom's answer had no header end")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            format!(
                "Bloom's answer had no status: {:?}",
                head.lines().next().unwrap_or("")
            )
        })?;
    let retry_after = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("retry-after")
            .then(|| v.trim().parse().ok())?
    });
    Ok(Reply {
        status,
        body: body.to_string(),
        retry_after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_encoded_once() {
        // A plugin id with an escape in it must arrive as written.
        assert_eq!(encode("au:aumu/dls%20/appl"), "au%3Aaumu%2Fdls%2520%2Fappl");
        assert_eq!(encode("a b,c"), "a%20b%2Cc");
        assert_eq!(encode("é"), "%C3%A9");
        assert_eq!(
            target("/api/x", &[("a", "1".into()), ("b", "x y".into())]),
            "/api/x?a=1&b=x%20y"
        );
        assert_eq!(target("/api/x", &[]), "/api/x");
    }

    #[test]
    fn responses_split_into_status_and_body() {
        let r = parse(
            b"HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\n\r\n{\"error\":\"no\"}",
        )
        .unwrap();
        assert_eq!(r.status, 409);
        assert_eq!(r.body, "{\"error\":\"no\"}");
        assert_eq!(r.retry_after, None);
        let busy = parse(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2\r\n\r\n{}").unwrap();
        assert_eq!(busy.retry_after, Some(2));
        assert!(parse(b"garbage").is_err());
    }
}
