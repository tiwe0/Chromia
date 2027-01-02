//! End-to-end tests for SPA hydration wait parameters (`wait_for_selector`,
//! `wait_for_function`, `wait_for_network_idle_ms`) across REST and WebSocket APIs.

use crate::fixtures::{TestServer, http_json, spawn_mock_target_server};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Spawns a local delayed-hydration SPA server:
/// - `GET /spa`: serves a thin shell that fetches `/api/data` after a short timer and
///   mounts `<div id="hydrated-ok">Hydrated SPA Data</div>` while setting `window.__spaReady = true`.
/// - `GET /api/data`: delays 80ms before returning JSON `{"message":"Hydrated SPA Data"}`.
async fn spawn_delayed_spa_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind delayed spa server");
    let addr = listener.local_addr().expect("spa local_addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let raw = String::from_utf8_lossy(&buf[..n]);
                let path = raw
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (content_type, body) = if path.starts_with("/api/data") {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    (
                        "application/json",
                        r#"{"message":"Hydrated SPA Data"}"#.to_string(),
                    )
                } else {
                    (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head><title>Delayed SPA</title></head>
<body>
  <div id="app">Loading...</div>
  <script>
    window.__spaReady = false;
    setTimeout(() => {
      fetch('/api/data')
        .then((res) => res.json())
        .then((data) => {
          const el = document.createElement('div');
          el.id = 'hydrated-ok';
          el.textContent = data.message;
          const app = document.getElementById('app');
          app.textContent = '';
          app.appendChild(el);
          window.__spaReady = true;
        });
    }, 120);
  </script>
</body>
</html>"#
                            .to_string(),
                    )
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

#[tokio::test]
async fn test_spa_wait_rest_ws_validation_and_timeout_recovery() {
    let (spa_addr, spa_handle) = spawn_delayed_spa_server().await;
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let mut server = TestServer::start("spa_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {created}");
    let inst_id = created["id"].as_str().expect("instance id").to_string();
    let spa_url = format!("http://{spa_addr}/spa");

    // 1. Validation rejects empty/whitespace-only selector/function and out-of-range idle ms
    for (payload, expected_code) in [
        (
            json!({ "url": spa_url, "wait_for_selector": "   " }),
            "invalid_wait_for_selector",
        ),
        (
            json!({ "url": spa_url, "wait_for_function": "\t\n" }),
            "invalid_wait_for_function",
        ),
        (
            json!({ "url": spa_url, "wait_for_network_idle_ms": 0 }),
            "invalid_wait_for_network_idle_ms",
        ),
        (
            json!({ "url": spa_url, "wait_for_network_idle_ms": 30_001 }),
            "invalid_wait_for_network_idle_ms",
        ),
    ] {
        let (status, err) = http_json(
            Method::POST,
            &format!("{base}/api/v1/instances/{inst_id}/navigate"),
            None,
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "validation body: {err}");
        assert_eq!(err["error"]["code"], expected_code);
    }

    // 2. REST navigate with `wait_for_selector` + `wait_for_network_idle_ms` waits for hydration
    let (status, rest_nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": spa_url,
            "timeout_ms": 10_000,
            "wait_for_selector": "#hydrated-ok",
            "wait_for_network_idle_ms": 150
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "REST SPA navigate: {rest_nav}");
    assert!(
        rest_nav["html"]
            .as_str()
            .unwrap_or("")
            .contains("hydrated-ok"),
        "expected #hydrated-ok in REST HTML: {}",
        rest_nav["html"]
    );
    assert!(
        rest_nav["text"]
            .as_str()
            .unwrap_or("")
            .contains("Hydrated SPA Data"),
        "expected hydrated text in REST snapshot: {}",
        rest_nav["text"]
    );

    // 3. WebSocket `page.navigate` with `wait_for_function` waits for hydration
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
        .await
        .expect("connect scoped ws");

    ws.send(WsMessage::Text(
        json!({
            "id": "spa-ws-1",
            "method": "page.navigate",
            "params": {
                "url": spa_url,
                "timeout_ms": 10_000,
                "wait_for_function": "Boolean(window.__spaReady)",
                "include_text": false
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("ws send spa navigate");
    let ws_resp: Value = match ws.next().await.unwrap().unwrap() {
        WsMessage::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("unexpected ws frame: {other:?}"),
    };
    assert_eq!(ws_resp["id"], "spa-ws-1");
    assert_eq!(ws_resp["ok"], true, "WS SPA navigate failed: {ws_resp}");
    assert!(
        ws_resp["result"]["html"]
            .as_str()
            .unwrap_or("")
            .contains("hydrated-ok"),
        "expected #hydrated-ok in WS HTML: {}",
        ws_resp["result"]["html"]
    );
    assert_eq!(ws_resp["result"]["text"], "", "nobody asked for the text");

    // 4. Unmatched `wait_for_selector` + `timeout_ms: 400` -> HTTP 504 promptly & zero HOL blocking
    let started = Instant::now();
    let (status, timeout_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": spa_url,
            "timeout_ms": 400,
            "wait_for_selector": "#never-appears"
        })),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504 on unmatched wait_for_selector, got {status}: {timeout_resp}"
    );
    assert_eq!(timeout_resp["error"]["code"], "navigation_timeout");
    assert!(
        elapsed < Duration::from_secs(2),
        "expected 400ms wait timeout in <2s, took {elapsed:?}"
    );

    // Immediate next request on the SAME instance must succeed cleanly
    let (status, follow_up) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "timeout_ms": 10_000,
            "include_html": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "follow-up navigate: {follow_up}");
    assert_eq!(follow_up["title"], "E2E App");
    assert_eq!(follow_up["html"], "", "nobody asked for the HTML");
    assert_ne!(follow_up["text"], "");

    let _ = ws.close(None).await;
    server.stop().await;
    spa_handle.abort();
    target_handle.abort();
}
