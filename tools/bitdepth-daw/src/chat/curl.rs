//! HTTP through `/usr/bin/curl` (every Mac has it; no HTTP crate). A
//! secret never goes on a command line, where any process can read it,
//! or in a URL: headers reach curl as a config on its stdin (`-K -`) and
//! the request body as a private (0600) temp file, removed afterwards.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use super::job::Stop;

#[cfg(not(windows))]
const CURL: &str = "/usr/bin/curl";
/// Windows 10 and later ship it on PATH.
#[cfg(windows)]
const CURL: &str = "curl.exe";

/// A value in a curl config file: quoted, with `\` and `"` escaped.
pub fn config_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The config curl reads from stdin: one `header = "Name: value"` per header.
pub fn config(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .map(|(k, v)| format!("header = {}\n", config_quote(&format!("{k}: {v}"))))
        .collect()
}

/// A request body in a file only this user can read, removed when dropped.
struct BodyFile(PathBuf);

impl BodyFile {
    fn new(body: &[u8]) -> Result<BodyFile, String> {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "bloom-chat-{}-{}-{nanos}.json",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // Windows' temp folder is the user's own already.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options
            .open(&path)
            .map_err(|e| format!("could not write the request: {e}"))?;
        let file = BodyFile(path);
        f.write_all(body)
            .map_err(|e| format!("could not write the request: {e}"))?;
        Ok(file)
    }
}

impl Drop for BodyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// POST `body` to `url` and hand each line of the reply to `line` as it
/// arrives (`-N`: unbuffered, for streams). An HTTP error's body arrives
/// as lines too; `Err` is for curl itself failing (no connection) — or
/// Stop, which ends it early with `Ok`.
pub fn stream(
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    stop: &Stop,
    mut line: impl FnMut(&str),
) -> Result<(), String> {
    let file = BodyFile::new(body)?;
    let mut child = crate::console::quiet(CURL)
        .args([
            "-sS",
            "-N",
            "--connect-timeout",
            "15",
            "-X",
            "POST",
            "-K",
            "-",
            "--data-binary",
        ])
        .arg(format!("@{}", file.0.display()))
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {CURL}: {e}"))?;
    if let Some(mut i) = child.stdin.take() {
        i.write_all(config(headers).as_bytes())
            .map_err(|e| format!("could not pass the headers to curl: {e}"))?;
    }
    let out = child.stdout.take();
    let err = child.stderr.take();
    stop.hold(child);
    // stderr on its own thread, so a chatty curl never blocks the stream.
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = err {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    if let Some(o) = out {
        for l in BufReader::new(o).lines() {
            let Ok(l) = l else { break };
            if stop.stopped() {
                break;
            }
            line(&l);
        }
    }
    let status = stop.release();
    let errs = errs.join().unwrap_or_default();
    drop(file);
    if stop.stopped() {
        return Ok(());
    }
    match status {
        Some(s) if s.success() => Ok(()),
        _ => Err(curl_error(url, errs.trim())),
    }
}

/// curl's own complaint, in plain words.
fn curl_error(url: &str, stderr: &str) -> String {
    let host = url.split('/').nth(2).unwrap_or(url);
    if stderr.contains("(7)")
        || stderr.contains("Failed to connect")
        || stderr.contains("Could not resolve")
    {
        format!("Could not reach {host}. Is it running, and is the address right? ({stderr})")
    } else if stderr.contains("(28)") {
        format!("{host} did not answer in time.")
    } else if stderr.is_empty() {
        format!("The request to {host} failed.")
    } else {
        format!("The request to {host} failed: {stderr}")
    }
}

/// A plain request to Bloom's own API (nothing secret): the response
/// body, whatever its status (errors explain themselves there).
pub fn call(method: &str, url: &str, body: Option<&str>) -> Result<String, String> {
    let mut cmd = crate::console::quiet(CURL);
    cmd.args(["-sS", "--max-time", "300", "-X", method]);
    if body.is_some() {
        cmd.args([
            "-H",
            "content-type: application/json",
            "--data-binary",
            "@-",
        ]);
    }
    let mut child = cmd
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {CURL}: {e}"))?;
    if let (Some(mut i), Some(b)) = (child.stdin.take(), body) {
        let _ = i.write_all(b.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(curl_error(url, String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_quoted_for_curls_config() {
        let c = config(&[
            ("x-api-key".into(), "sk-\"a\\b".into()),
            ("anthropic-version".into(), "2023-06-01".into()),
        ]);
        assert_eq!(
            c,
            "header = \"x-api-key: sk-\\\"a\\\\b\"\nheader = \"anthropic-version: 2023-06-01\"\n"
        );
    }

    #[test]
    fn the_body_file_is_private_and_removed() {
        let f = BodyFile::new(b"{}").unwrap();
        let p = f.0.clone();
        #[cfg(unix)]
        {
            let mode = std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&p).unwrap().permissions(),
            );
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(f);
        assert!(!p.exists());
    }

    #[test]
    fn a_stream_sends_headers_from_stdin_and_the_body_from_the_file() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut r = BufReader::new(conn.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut l = String::new();
                r.read_line(&mut l).unwrap();
                if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if l == "\r\n" {
                    break;
                }
                head.push_str(&l);
            }
            let mut body = vec![0; length];
            r.read_exact(&mut body).unwrap();
            let mut w = conn;
            w.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: one\n\ndata: two\n\n").unwrap();
            (head, String::from_utf8(body).unwrap())
        });
        let mut lines = Vec::new();
        stream(
            &url,
            &[("x-api-key".into(), "sk-secret".into())],
            br#"{"stream":true}"#,
            &Stop::default(),
            |l| lines.push(l.to_string()),
        )
        .unwrap();
        let (head, body) = server.join().unwrap();
        assert!(
            head.starts_with("POST /v1/messages") && head.contains("x-api-key: sk-secret"),
            "{head}"
        );
        assert_eq!(body, r#"{"stream":true}"#);
        assert_eq!(lines, ["data: one", "", "data: two", ""]);
    }

    #[test]
    fn an_unreachable_host_is_said_plainly() {
        assert!(curl_error(
            "http://localhost:11434/v1/chat/completions",
            "curl: (7) Failed to connect to localhost port 11434"
        )
        .starts_with("Could not reach localhost:11434."));
    }
}
