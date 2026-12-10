//! A provider route's custom headers can never override the credentials the
//! route itself supplies.
//!
//! `Client` forwards `route.headers` verbatim — that is what lets a user pin an
//! organisation id or a beta flag — but four names are dropped first:
//! `authorization`, `x-api-key`, `content-type` and `anthropic-version`. Without
//! that filter, a `headers` block copied from a doc snippet could silently
//! replace the API key this Agent authenticated with, and the failure would read
//! as "provider rejected the key" rather than as a configuration override.
//!
//! The assertion is on the wire: a real listener records the request it was
//! sent, so the test shows what the provider would actually have received.
use super::schema::ProtocolConfig;
use super::tests::{canonical_request, protocol_target};
use super::*;
use futures::StreamExt;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// One complete Chat Completions stream: a content delta, a finish reason, and
/// the `[DONE]` sentinel.
const CHAT_SSE: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"pong\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

/// Answer one request and hand back the request head (start line + headers),
/// lowercased, so the caller can assert on what reached the wire.
async fn capture_one_request() -> (String, tokio::task::JoinHandle<String>) {
    crate::test_support::ensure_fd_headroom();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0; 4096];
        let head_end = loop {
            let n = socket.read(&mut buf).await.unwrap();
            assert_ne!(n, 0, "request ended before its headers");
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|b| b == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                            .map(|value| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break end;
                }
            }
        };
        let head = String::from_utf8_lossy(&request[..head_end]).to_string();
        let body = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            CHAT_SSE.len(),
            CHAT_SSE
        );
        socket.write_all(body.as_bytes()).await.unwrap();
        let _ = socket.shutdown().await;
        head
    });
    (base, task)
}

fn chat_target_with_headers(base: &str) -> schema::ResolvedModelTarget {
    let mut target = protocol_target(
        base,
        ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
    );
    target.route.headers = [
        // Dropped: these four are the client's to set, and a route that could
        // override them could impersonate another account or corrupt framing.
        ("Authorization".to_string(), "Bearer override".to_string()),
        ("X-Api-Key".to_string(), "override".to_string()),
        ("Content-Type".to_string(), "text/plain".to_string()),
        ("Anthropic-Version".to_string(), "1999-01-01".to_string()),
        // Kept: an ordinary provider-specific header.
        ("X-Organisation".to_string(), "org-42".to_string()),
    ]
    .into_iter()
    .collect();
    target
}

#[tokio::test]
async fn route_headers_cannot_override_credentials_or_framing() {
    let (base, server) = capture_one_request().await;
    let client = Client::from_target(chat_target_with_headers(&base));
    let mut stream = client.stream_model(canonical_request()).await.unwrap();
    // Drain the stream so the request has certainly been written and answered.
    while stream.next().await.is_some() {}
    let head = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("the request must reach the listener")
        .unwrap();

    let header = |name: &str| -> Option<String> {
        head.lines()
            .find_map(|line| line.strip_prefix(&format!("{name}:")))
            .map(|value| value.trim().to_string())
    };

    // The credential is the route's, not the header block's.
    let authorization = header("authorization").unwrap_or_default();
    assert_eq!(
        authorization.to_ascii_lowercase(),
        "bearer secret",
        "the credential must be the route's own: {head}"
    );
    // The overrides are gone, not merely outranked: a duplicated header would
    // let the provider pick either one.
    assert!(header("x-api-key").is_none(), "{head}");
    assert!(header("anthropic-version").is_none(), "{head}");
    // Framing stays the client's: one content-type, the JSON one it set.
    assert_eq!(
        header("content-type").as_deref(),
        Some("application/json"),
        "{head}"
    );
    // An ordinary header still travels.
    assert_eq!(
        header("x-organisation").as_deref(),
        Some("org-42"),
        "{head}"
    );
}
