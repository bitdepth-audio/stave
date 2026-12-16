//! POST /api/chat?text=MESSAGE (or the message as the body): open the
//! chat window and send MESSAGE as if it had been typed there, to the
//! selected provider with the same tools; the reply streams into the
//! window. Answers 202 at once (the reply takes as long as it takes), 400
//! for no message, 409 while a reply is running or no window is open.

use crate::studio::{ask_chat, Shared};

/// (status, content type, body) for the API's response.
pub fn post(
    st: &Shared,
    text: Option<String>,
    body: &[u8],
) -> (&'static str, &'static str, String) {
    let text = text.unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    let text = text.trim();
    let refuse = |status, e: String| {
        (
            status,
            "application/json",
            serde_json::json!({ "error": e }).to_string(),
        )
    };
    if text.is_empty() {
        return refuse(
            "400 Bad Request",
            "chat needs text=MESSAGE (or the message as the body)".into(),
        );
    }
    match ask_chat(st, text) {
        Ok(()) => (
            "202 Accepted",
            "application/json",
            serde_json::json!({ "accepted": true, "text": text }).to_string(),
        ),
        Err(e) => refuse("409 Conflict", e),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use crate::studio::{on_change, set_chat_running, take_chat_message, test_shared};

    /// One request to a served API; the status line and the body.
    fn send(addr: &str, req: &str) -> (String, String) {
        let mut c = TcpStream::connect(addr.trim_start_matches("http://")).unwrap();
        c.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        let status = out.lines().next().unwrap_or("").to_string();
        let body = out
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_string())
            .unwrap_or_default();
        (status, body)
    }

    #[test]
    fn the_route_hands_the_message_to_the_window_or_refuses() {
        let st = test_shared(Vec::new());
        let addr =
            crate::api::serve(&st, std::net::TcpListener::bind("127.0.0.1:0").unwrap()).unwrap();
        let post = |q: &str| {
            send(
                &addr,
                &format!("POST /api/chat{q} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            )
        };

        let (status, body) = post("?text=mute+the+drums");
        assert!(status.contains("409"), "no window, no chat: {status}");
        assert!(body.contains("without its window"), "{body}");

        on_change(&st, || {});
        let (status, body) = post("?text=mute%20the%20drums");
        assert!(status.contains("202"), "{status} {body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["text"],
            "mute the drums"
        );
        let (status, _) = post("?text=solo+the+bass");
        assert!(status.contains("409"), "one message waiting already");
        assert_eq!(take_chat_message(&st).as_deref(), Some("mute the drums"));

        set_chat_running(&st, true);
        let (status, body) = post("?text=solo+the+bass");
        assert!(
            status.contains("409") && body.contains("already working"),
            "{status} {body}"
        );
        set_chat_running(&st, false);

        let (status, _) = post("");
        assert!(status.contains("400"), "{status}");
        let msg = "set the tempo to 96";
        let (status, _) = send(
            &addr,
            &format!(
                "POST /api/chat HTTP/1.1\r\nContent-Length: {}\r\n\r\n{msg}",
                msg.len()
            ),
        );
        assert!(status.contains("202"), "the message as the body: {status}");
        assert_eq!(take_chat_message(&st).as_deref(), Some(msg));
        let (status, _) = send(&addr, "GET /api/chat HTTP/1.1\r\n\r\n");
        assert!(status.contains("404"), "POST only: {status}");
    }
}
