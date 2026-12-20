//! Localhost HTTP API gateway for Bloom (`127.0.0.1`): DNS-rebinding `Host`
//! admission, cross-site browser (`Origin` / `Sec-Fetch-Site`) protection,
//! bounded header/body parsing, active connection cap, tiered token-bucket rate
//! limiting (with stop/cancel exemptions), and bad-actor strike quarantine.
//!
//! Pure control-plane protection: never touches or blocks the real-time audio thread.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maximum HTTP request line + headers block size (16 KiB).
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Maximum number of HTTP headers accepted per request.
pub const MAX_HEADER_COUNT: usize = 64;
/// Maximum HTTP request body size (1 MiB).
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Maximum simultaneous HTTP connections handled concurrently.
pub const MAX_ACTIVE_CONNECTIONS: usize = 32;
/// Socket read/write timeout preventing slowloris connection exhaustion.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_TRACKED_ACTORS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteTier {
    /// Transport/render/job stops: never rate-limited or quarantined.
    Stop,
    /// High-frequency loopback telemetry (`GET /api/meters`, `GET /api/state`).
    Telemetry,
    /// Expensive mutations (`/api/script`, `/api/export`, `/api/develop/*`, `/api/project/*`).
    HeavyWrite,
    /// Standard control reads and edits.
    Standard,
}

#[derive(Debug, Clone, Copy)]
pub struct TierRate {
    pub per_minute: u32,
    pub burst: u32,
}

#[derive(Debug, Clone)]
pub struct GatewayPolicy {
    pub telemetry: TierRate,
    pub heavy_write: TierRate,
    pub standard: TierRate,
    pub strike_window: Duration,
    pub strike_threshold: u32,
    pub base_quarantine: Duration,
    pub max_quarantine: Duration,
}

impl Default for GatewayPolicy {
    fn default() -> Self {
        Self {
            telemetry: TierRate {
                per_minute: 3600,
                burst: 300,
            },
            heavy_write: TierRate {
                per_minute: 120,
                burst: 30,
            },
            standard: TierRate {
                per_minute: 600,
                burst: 120,
            },
            strike_window: Duration::from_secs(300),
            strike_threshold: 12,
            base_quarantine: Duration::from_secs(120),
            max_quarantine: Duration::from_secs(900),
        }
    }
}

impl GatewayPolicy {
    fn rate_for(&self, tier: RouteTier) -> Option<TierRate> {
        match tier {
            RouteTier::Stop => None,
            RouteTier::Telemetry => Some(self.telemetry),
            RouteTier::HeavyWrite => Some(self.heavy_write),
            RouteTier::Standard => Some(self.standard),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn new(rate: TierRate, now: Instant) -> Self {
        Self {
            tokens: f64::from(rate.burst),
            at: now,
        }
    }

    fn take(&mut self, rate: TierRate, now: Instant) -> Result<u32, u64> {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        let refill = elapsed * (f64::from(rate.per_minute) / 60.0);
        self.tokens = (self.tokens + refill).min(f64::from(rate.burst));
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(self.tokens.floor().max(0.0) as u32)
        } else {
            let per_sec = (f64::from(rate.per_minute) / 60.0).max(0.01);
            let wait = ((1.0 - self.tokens) / per_sec).ceil().max(1.0) as u64;
            Err(wait)
        }
    }
}

struct ActorState {
    buckets: HashMap<RouteTier, Bucket>,
    strikes: Vec<(Instant, u32)>,
    quarantined_until: Option<Instant>,
    quarantine_count: u32,
    last_seen: Instant,
}

impl ActorState {
    fn new(now: Instant) -> Self {
        Self {
            buckets: HashMap::new(),
            strikes: Vec::new(),
            quarantined_until: None,
            quarantine_count: 0,
            last_seen: now,
        }
    }
}

/// Shared HTTP gateway state across connections on a Bloom listener.
pub struct ApiGateway {
    policy: GatewayPolicy,
    actors: Mutex<HashMap<String, ActorState>>,
    active_conns: AtomicUsize,
}

impl Default for ApiGateway {
    fn default() -> Self {
        Self::new(GatewayPolicy::default())
    }
}

pub struct ConnGuard {
    gw: Arc<ApiGateway>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.gw.active_conns.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Default)]
pub struct ParsedRequest {
    pub method: String,
    pub target: String,
    pub host: Option<String>,
    pub origin: Option<String>,
    pub sec_fetch_site: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub struct GatewayReply {
    pub status: &'static str,
    pub content_type: &'static str,
    pub body: String,
    pub retry_after: Option<u64>,
    pub rate_remaining: Option<u32>,
}

impl GatewayReply {
    pub fn json_error(status: &'static str, message: &str, retry_after: Option<u64>) -> Self {
        let body = serde_json::json!({ "error": message }).to_string();
        Self {
            status,
            content_type: "application/json",
            body,
            retry_after,
            rate_remaining: None,
        }
    }
}

impl ApiGateway {
    pub fn new(policy: GatewayPolicy) -> Self {
        Self {
            policy,
            actors: Mutex::new(HashMap::new()),
            active_conns: AtomicUsize::new(0),
        }
    }

    pub fn try_acquire_conn(self: &Arc<Self>) -> Option<ConnGuard> {
        let mut cur = self.active_conns.load(Ordering::Acquire);
        loop {
            if cur >= MAX_ACTIVE_CONNECTIONS {
                return None;
            }
            match self.active_conns.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(ConnGuard {
                        gw: Arc::clone(self),
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }

    /// Derive an actor bucket key. Because local browser tabs and CLI clients
    /// all arrive from `127.0.0.1`, cross-origin untrusted callers get keyed
    /// separately by their `Origin` so a malicious browser tab getting
    /// quarantined can never lock out local `bitdepth` CLI or `bloom-mcp`!
    pub fn actor_key(peer_ip: Option<IpAddr>, origin: Option<&str>) -> String {
        let ip = peer_ip
            .map(|p| p.to_string())
            .unwrap_or_else(|| "127.0.0.1".into());
        if let Some(orig) = origin.map(str::trim).filter(|s| !s.is_empty()) {
            let capped: String = orig.chars().take(96).collect();
            format!("{ip}|origin:{capped}")
        } else {
            format!("{ip}|local")
        }
    }

    pub fn check_quarantine(&self, actor: &str, now: Instant) -> Option<u64> {
        let Ok(map) = self.actors.lock() else {
            return None;
        };
        let state = map.get(actor)?;
        let until = state.quarantined_until?;
        if until > now {
            Some(until.saturating_duration_since(now).as_secs().max(1))
        } else {
            None
        }
    }

    pub fn check_rate(
        &self,
        actor: &str,
        tier: RouteTier,
        now: Instant,
    ) -> Result<Option<u32>, u64> {
        let Some(rate) = self.policy.rate_for(tier) else {
            return Ok(None);
        };
        let Ok(mut map) = self.actors.lock() else {
            return Ok(None);
        };
        self.evict_if_full(&mut map, actor, now);
        let entry = map
            .entry(actor.to_owned())
            .or_insert_with(|| ActorState::new(now));
        entry.last_seen = now;
        let bucket = entry
            .buckets
            .entry(tier)
            .or_insert_with(|| Bucket::new(rate, now));
        bucket.take(rate, now).map(Some)
    }

    pub fn record_strike(&self, actor: &str, weight: u32, reason: &str, now: Instant) {
        if weight == 0 {
            return;
        }
        let Ok(mut map) = self.actors.lock() else {
            return;
        };
        self.evict_if_full(&mut map, actor, now);
        let entry = map
            .entry(actor.to_owned())
            .or_insert_with(|| ActorState::new(now));
        entry.last_seen = now;
        if entry.quarantined_until.is_some_and(|u| u > now) {
            return;
        }
        let window = self.policy.strike_window;
        entry
            .strikes
            .retain(|(ts, _)| now.saturating_duration_since(*ts) < window);
        entry.strikes.push((now, weight));
        let total: u32 = entry
            .strikes
            .iter()
            .fold(0u32, |acc, (_, w)| acc.saturating_add(*w));
        if total >= self.policy.strike_threshold {
            entry.strikes.clear();
            entry.quarantine_count = entry.quarantine_count.saturating_add(1);
            let mult = 1_u32
                .checked_shl(entry.quarantine_count.saturating_sub(1).min(3))
                .unwrap_or(8);
            let dur = (self.policy.base_quarantine * mult).min(self.policy.max_quarantine);
            entry.quarantined_until = Some(now + dur);
            eprintln!(
                "[bloom-api-gateway] bad actor quarantined: actor={actor} reason={reason} strikes={total} cooldown_secs={}",
                dur.as_secs()
            );
        }
    }

    fn evict_if_full(&self, map: &mut HashMap<String, ActorState>, incoming: &str, now: Instant) {
        if map.len() < MAX_TRACKED_ACTORS || map.contains_key(incoming) {
            return;
        }
        map.retain(|_, s| {
            s.quarantined_until.is_some_and(|u| u > now)
                || now.saturating_duration_since(s.last_seen) < Duration::from_secs(600)
        });
        if map.len() >= MAX_TRACKED_ACTORS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
    }
}

pub fn classify_route(method: &str, target: &str) -> RouteTier {
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    if path == "/api/stop"
        || path == "/api/cancel"
        || path == "/api/develop/cancel"
        || (path == "/api/capture" && q.contains("op=cancel"))
    {
        return RouteTier::Stop;
    }
    if method == "GET" && matches!(path, "/api/meters" | "/api/state" | "/") {
        return RouteTier::Telemetry;
    }
    if method == "POST"
        && (path == "/api/script"
            || path == "/api/export"
            || path == "/api/bounce"
            || path == "/api/freeze"
            || path == "/api/scan"
            || path == "/api/import"
            || path.starts_with("/api/project/")
            || path.starts_with("/api/develop/"))
    {
        return RouteTier::HeavyWrite;
    }
    RouteTier::Standard
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        trimmed.split(':').next().unwrap_or(trimmed)
    };
    matches!(
        host_only.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

pub fn is_allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(authority) = rest.map(|r| r.split('/').next().unwrap_or(r)) else {
        return false;
    };
    is_loopback_host(authority)
}

/// Bounded HTTP/1.1 request parser preventing header OOM and oversized body truncation.
pub fn parse_http_request<R: Read>(stream: R) -> Result<ParsedRequest, GatewayReply> {
    let mut header_reader = BufReader::new(stream.take(MAX_HEADER_BYTES as u64 + 1));
    let mut header_bytes = 0usize;
    let mut req_line = String::new();
    let n = header_reader.read_line(&mut req_line).map_err(|_| {
        GatewayReply::json_error("400 Bad Request", "could not read request line", None)
    })?;
    if n == 0 {
        return Err(GatewayReply::json_error(
            "400 Bad Request",
            "empty request",
            None,
        ));
    }
    header_bytes += n;
    if header_bytes > MAX_HEADER_BYTES {
        return Err(GatewayReply::json_error(
            "431 Request Header Fields Too Large",
            "request line too large",
            None,
        ));
    }

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    if method.is_empty() || !target.starts_with('/') {
        return Err(GatewayReply::json_error(
            "400 Bad Request",
            "malformed request line",
            None,
        ));
    }

    let mut host = None;
    let mut origin = None;
    let mut sec_fetch_site = None;
    let mut content_length: usize = 0;
    let mut count = 0usize;

    loop {
        let mut line = String::new();
        let read_n = header_reader
            .read_line(&mut line)
            .map_err(|_| GatewayReply::json_error("400 Bad Request", "malformed headers", None))?;
        if read_n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        header_bytes += read_n;
        count += 1;
        if header_bytes > MAX_HEADER_BYTES || count > MAX_HEADER_COUNT {
            return Err(GatewayReply::json_error(
                "431 Request Header Fields Too Large",
                "headers exceed limit",
                None,
            ));
        }
        if let Some((name, val)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let value = val.trim();
            match key.as_str() {
                "host" => host = Some(value.to_owned()),
                "origin" => origin = Some(value.to_owned()),
                "sec-fetch-site" => sec_fetch_site = Some(value.to_owned()),
                "content-length" => {
                    content_length = value.parse::<usize>().map_err(|_| {
                        GatewayReply::json_error(
                            "400 Bad Request",
                            "invalid content-length header",
                            None,
                        )
                    })?;
                    if content_length > MAX_BODY_BYTES {
                        return Err(GatewayReply::json_error(
                            "413 Payload Too Large",
                            "request body exceeds 1 MiB limit",
                            None,
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    // Reclaim the underlying stream with any buffered body bytes still in BufReader.
    let buffered = header_reader.buffer().to_vec();
    let inner_take = header_reader.into_inner();
    let mut raw_stream = inner_take.into_inner();
    let mut body = Vec::with_capacity(content_length);
    let take_from_buf = buffered.len().min(content_length);
    body.extend_from_slice(&buffered[..take_from_buf]);
    let remaining = content_length.saturating_sub(take_from_buf);
    if remaining > 0 {
        let mut tail = vec![0u8; remaining];
        raw_stream.read_exact(&mut tail).map_err(|_| {
            GatewayReply::json_error("400 Bad Request", "truncated request body", None)
        })?;
        body.extend_from_slice(&tail);
    }

    Ok(ParsedRequest {
        method,
        target,
        host,
        origin,
        sec_fetch_site,
        body,
    })
}

/// Evaluates gateway admission, rate limits, bad-actor quarantine, and invokes `dispatch`.
pub fn process_request<F>(
    gw: &ApiGateway,
    peer_ip: Option<IpAddr>,
    req: &ParsedRequest,
    now: Instant,
    dispatch_fn: F,
) -> GatewayReply
where
    F: FnOnce(&str, &str, &[u8]) -> (&'static str, &'static str, String),
{
    let actor = ApiGateway::actor_key(peer_ip, req.origin.as_deref());
    let tier = classify_route(&req.method, &req.target);

    // 1. Quarantine check (never blocks Stop routes!).
    if tier != RouteTier::Stop {
        if let Some(wait) = gw.check_quarantine(&actor, now) {
            return GatewayReply::json_error(
                "429 Too Many Requests",
                "too many failed or unauthorized requests: temporarily blocked",
                Some(wait),
            );
        }
    }

    // 2. Host header check (defeats DNS rebinding against 127.0.0.1:7350).
    if let Some(host) = req.host.as_deref() {
        if !is_loopback_host(host) {
            gw.record_strike(&actor, 6, "dns-rebinding-host", now);
            return GatewayReply::json_error(
                "403 Forbidden",
                "Host header must be loopback (127.0.0.1 or localhost)",
                None,
            );
        }
    }

    // 3. Cross-site browser guard (`Sec-Fetch-Site: cross-site` or non-loopback `Origin`).
    if req
        .sec_fetch_site
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
    {
        gw.record_strike(&actor, 4, "cross-site-fetch", now);
        return GatewayReply::json_error(
            "403 Forbidden",
            "cross-site browser requests to Bloom localhost API are forbidden",
            None,
        );
    }
    if let Some(orig) = req.origin.as_deref() {
        if !is_allowed_origin(orig) {
            gw.record_strike(&actor, 4, "untrusted-origin", now);
            return GatewayReply::json_error(
                "403 Forbidden",
                "Origin is not allowed to call Bloom localhost API",
                None,
            );
        }
    }

    // 4. Method whitelist.
    if !matches!(req.method.as_str(), "GET" | "POST") {
        gw.record_strike(&actor, 2, "unsupported-method", now);
        return GatewayReply::json_error(
            "405 Method Not Allowed",
            "only GET and POST are supported",
            None,
        );
    }

    // 5. Tiered token-bucket rate limit (exempts Stop routes).
    let rate_remaining = match gw.check_rate(&actor, tier, now) {
        Ok(rem) => rem,
        Err(wait) => {
            gw.record_strike(&actor, 2, "rate-limit", now);
            return GatewayReply::json_error(
                "429 Too Many Requests",
                "rate limit exceeded: slow down",
                Some(wait),
            );
        }
    };

    // 6. Dispatch to Bloom API handler and record bad-actor strikes on 404 scanner hits.
    let (status, content_type, body) = dispatch_fn(&req.method, &req.target, &req.body);
    if status.starts_with("404") {
        gw.record_strike(&actor, 2, "not-found-probe", now);
    }

    GatewayReply {
        status,
        content_type,
        body,
        retry_after: None,
        rate_remaining,
    }
}

pub fn format_http_response(reply: &GatewayReply) -> Vec<u8> {
    let mut headers = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n",
        reply.status,
        reply.content_type,
        reply.body.len()
    );
    if let Some(wait) = reply.retry_after {
        headers.push_str(&format!("Retry-After: {wait}\r\n"));
    }
    if let Some(rem) = reply.rate_remaining {
        headers.push_str(&format!("X-RateLimit-Remaining: {rem}\r\n"));
    }
    headers.push_str("\r\n");
    let mut out = headers.into_bytes();
    out.extend_from_slice(reply.body.as_bytes());
    out
}

pub type SharedGateway = Arc<ApiGateway>;

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_dispatch(
        method: &str,
        target: &str,
        _body: &[u8],
    ) -> (&'static str, &'static str, String) {
        match (method, target) {
            ("GET", "/api/state") => ("200 OK", "application/json", r#"{"ok":true}"#.into()),
            ("POST", "/api/script") => ("200 OK", "application/json", r#"{"ok":true}"#.into()),
            ("POST", "/api/stop") => ("200 OK", "application/json", r#"{"stopped":true}"#.into()),
            _ => ("404 Not Found", "text/plain", "not found\n".into()),
        }
    }

    #[test]
    fn blocks_dns_rebinding_and_cross_site_browser_origins_while_isolating_local_cli() {
        let gw = ApiGateway::new(GatewayPolicy {
            strike_threshold: 8,
            ..Default::default()
        });
        let now = Instant::now();

        // 1. DNS rebinding Host header rejected with 403.
        let rebind = ParsedRequest {
            method: "POST".into(),
            target: "/api/script".into(),
            host: Some("attacker.example:7350".into()),
            ..Default::default()
        };
        let r1 = process_request(&gw, None, &rebind, now, dummy_dispatch);
        assert_eq!(r1.status, "403 Forbidden");

        // 2. Malicious webpage cross-site requests get quarantined by Origin key WITHOUT locking out local CLI!
        for _ in 0..2 {
            let evil_tab = ParsedRequest {
                method: "POST".into(),
                target: "/api/script".into(),
                host: Some("127.0.0.1:7350".into()),
                origin: Some("https://evil.example".into()),
                sec_fetch_site: Some("cross-site".into()),
                ..Default::default()
            };
            let res = process_request(&gw, None, &evil_tab, now, dummy_dispatch);
            assert_eq!(res.status, "403 Forbidden");
        }
        // Third hit from evil.example is now quarantined (429).
        let evil_again = ParsedRequest {
            method: "GET".into(),
            target: "/api/state".into(),
            host: Some("127.0.0.1:7350".into()),
            origin: Some("https://evil.example".into()),
            ..Default::default()
        };
        let quarantined = process_request(&gw, None, &evil_again, now, dummy_dispatch);
        assert_eq!(quarantined.status, "429 Too Many Requests");
        assert!(quarantined.retry_after.is_some());

        // Meanwhile local CLI (no Origin header) still works completely unaffected!
        let cli_req = ParsedRequest {
            method: "POST".into(),
            target: "/api/script".into(),
            host: Some("127.0.0.1:7350".into()),
            ..Default::default()
        };
        let cli_res = process_request(&gw, None, &cli_req, now, dummy_dispatch);
        assert_eq!(cli_res.status, "200 OK");
    }

    #[test]
    fn rate_limits_heavy_writes_but_never_starves_stop_commands() {
        let gw = ApiGateway::new(GatewayPolicy {
            heavy_write: TierRate {
                per_minute: 60,
                burst: 2,
            },
            strike_threshold: 4,
            ..Default::default()
        });
        let now = Instant::now();
        let req = ParsedRequest {
            method: "POST".into(),
            target: "/api/script".into(),
            host: Some("127.0.0.1:7350".into()),
            ..Default::default()
        };

        assert_eq!(
            process_request(&gw, None, &req, now, dummy_dispatch).status,
            "200 OK"
        );
        assert_eq!(
            process_request(&gw, None, &req, now, dummy_dispatch).status,
            "200 OK"
        );
        assert_eq!(
            process_request(&gw, None, &req, now, dummy_dispatch).status,
            "429 Too Many Requests"
        );
        assert_eq!(
            process_request(&gw, None, &req, now, dummy_dispatch).status,
            "429 Too Many Requests"
        );

        // Even while rate-limited AND quarantined, POST /api/stop MUST succeed immediately!
        let stop = ParsedRequest {
            method: "POST".into(),
            target: "/api/stop".into(),
            host: Some("127.0.0.1:7350".into()),
            ..Default::default()
        };
        assert_eq!(
            process_request(&gw, None, &stop, now, dummy_dispatch).status,
            "200 OK"
        );
    }

    #[test]
    fn parser_rejects_oversized_body_and_preserves_valid_payload() {
        let raw_ok = b"POST /api/script HTTP/1.1\r\nHost: 127.0.0.1:7350\r\nContent-Length: 13\r\n\r\nreturn 1 + 2;";
        let parsed = parse_http_request(&raw_ok[..]).expect("valid request");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.target, "/api/script");
        assert_eq!(parsed.body, b"return 1 + 2;");

        let raw_big = format!(
            "POST /api/script HTTP/1.1\r\nHost: 127.0.0.1:7350\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        let err = parse_http_request(raw_big.as_bytes()).expect_err("oversized");
        assert_eq!(err.status, "413 Payload Too Large");
    }
}
