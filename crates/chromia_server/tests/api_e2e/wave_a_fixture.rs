//! Local mock HTTP/1.1 target server and WebSocket RPC helper for Wave A
//! control-plane E2E tests. Always drains full request headers/body and calls
//! `TcpStream::shutdown()` before dropping so Windows runners never see RST.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Default)]
pub(crate) struct TargetHits {
    pub(crate) blocked_css: AtomicUsize,
    pub(crate) allowed_css: AtomicUsize,
    pub(crate) blocked_api: AtomicUsize,
    pub(crate) mocked_api: AtomicUsize,
}

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .min(1024 * 1024);

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Some((method, path, headers, body))
}

pub(crate) async fn spawn_wave_a_target_server()
-> (SocketAddr, Arc<TargetHits>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind wave_a target server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(TargetHits::default());
    let server_hits = Arc::clone(&hits);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&server_hits);
            tokio::spawn(async move {
                let Some((method, path, headers, body)) = read_http_request(&mut stream).await
                else {
                    return;
                };

                let mut extra_headers: Vec<String> = Vec::new();
                let (status_line, content_type, resp_body): (&str, &str, Vec<u8>) = match (
                    method.as_str(),
                    path.as_str(),
                ) {
                    ("GET", "/app") => {
                        extra_headers
                            .push("Set-Cookie: sid=http-only-secret; Path=/; HttpOnly".to_string());
                        extra_headers.push("Set-Cookie: ui=dark; Path=/".to_string());
                        let html = r#"<!doctype html>
<html>
<head>
  <title>Wave A E2E App</title>
  <link rel="stylesheet" href="/denied.css" />
  <link rel="stylesheet" href="/allowed.css" />
</head>
<body>
  <main>
    <h1>Chromia Wave A Control Plane Verification Page</h1>
    <p>This page exercises response capture, URL and resource-type filtering, synthetic mocks, cookie jar sharing, and bandwidth metering.</p>
    <div id="status">initializing</div>
  </main>
  <script>
    window.__waveA = { ready: false };
    (async () => {
      const items = await fetch('/api/items').then(r => r.json());
      const mocked = await fetch('/api/mocked').then(r => r.json());
      let deniedFailed = false;
      try {
        await fetch('/api/denied');
      } catch (_e) {
        deniedFailed = true;
      }
      window.__waveA = { ready: true, items, mocked, deniedFailed };
      document.getElementById('status').textContent = 'ready';
    })();
  </script>
</body>
</html>"#;
                        (
                            "200 OK",
                            "text/html; charset=utf-8",
                            html.as_bytes().to_vec(),
                        )
                    }
                    ("GET", "/denied.css") => {
                        hits.blocked_css.fetch_add(1, Ordering::SeqCst);
                        ("200 OK", "text/css", b"body { color: red; }".to_vec())
                    }
                    ("GET", "/allowed.css") => {
                        hits.allowed_css.fetch_add(1, Ordering::SeqCst);
                        ("200 OK", "text/css", b"body { color: green; }".to_vec())
                    }
                    ("GET", "/api/items") => (
                        "200 OK",
                        "application/json",
                        br#"{"items":[1,2,3],"source":"live"}"#.to_vec(),
                    ),
                    ("GET", "/api/denied") => {
                        hits.blocked_api.fetch_add(1, Ordering::SeqCst);
                        ("200 OK", "application/json", br#"{"secret":true}"#.to_vec())
                    }
                    ("GET", "/api/mocked") => {
                        hits.mocked_api.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            "application/json",
                            br#"{"source":"real-origin"}"#.to_vec(),
                        )
                    }
                    ("GET", "/api/delayed") => {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        (
                            "200 OK",
                            "application/json",
                            br#"{"delayed":true,"answer":42}"#.to_vec(),
                        )
                    }
                    ("POST", "/api/submit") => {
                        let body_str = String::from_utf8_lossy(&body).to_string();
                        let custom = headers.get("x-custom").cloned().unwrap_or_default();
                        let payload = json!({
                            "method": "POST",
                            "received": body_str,
                            "x_custom": custom,
                        });
                        (
                            "200 OK",
                            "application/json",
                            serde_json::to_vec(&payload).unwrap(),
                        )
                    }
                    ("GET", "/api/whoami") => {
                        let payload = json!({
                            "cookie": headers.get("cookie").cloned().unwrap_or_default(),
                            "sec_fetch_dest": headers.get("sec-fetch-dest").cloned().unwrap_or_default(),
                            "has_ua": headers.contains_key("user-agent"),
                        });
                        (
                            "200 OK",
                            "application/json",
                            serde_json::to_vec(&payload).unwrap(),
                        )
                    }
                    ("POST", "/api/set-cookie") => {
                        extra_headers.push("Set-Cookie: api_tok=from-api; Path=/".to_string());
                        extra_headers
                            .push("Set-Cookie: api_ho=secret-api; Path=/; HttpOnly".to_string());
                        let body_str = String::from_utf8_lossy(&body).to_string();
                        let payload = json!({ "updated": true, "echo": body_str });
                        (
                            "200 OK",
                            "application/json",
                            serde_json::to_vec(&payload).unwrap(),
                        )
                    }
                    ("GET", "/api/binary") => (
                        "200 OK",
                        "application/octet-stream",
                        vec![0x00, 0xFF, 0x10, 0xAB, 0xCD],
                    ),
                    _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                };

                let mut resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for h in extra_headers {
                    resp.push_str(&h);
                    resp.push_str("\r\n");
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(&resp_body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    (addr, hits, handle)
}

pub(crate) async fn ws_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    let payload = json!({ "id": id, "method": method, "params": params });
    ws.send(WsMessage::Text(payload.to_string().into()))
        .await
        .expect("send ws frame");
    let frame = ws
        .next()
        .await
        .expect("ws stream open")
        .expect("valid ws frame");
    let text = frame.into_text().expect("text frame");
    let parsed: Value = serde_json::from_str(&text).expect("valid ws json");
    assert_eq!(parsed["id"], id);
    parsed
}
