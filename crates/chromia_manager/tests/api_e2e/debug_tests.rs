//! End-to-end tests for the `debug` feature: embedded `/ui` asset server, CSP headers,
//! Bearer auth gating, `/api/v1/instances/{id}/diagnostics`, `/preview` HTML sanitization,
//! and WebSocket `debug.diagnostics`.

#![cfg(feature = "debug")]

use crate::fixtures::{TestServer, http_json, http_raw_response};
use chromia_manager::debug_ui::UI_CONTENT_SECURITY_POLICY;
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Local HTTP/1.1 target serving a page that emits console logs, a JS error, a `fetch()`,
/// a `document.cookie` write, styled layout boxes, and active-content payloads to test
/// server-side sanitization in `/preview`.
async fn spawn_debug_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind debug target");
    let addr = listener.local_addr().expect("debug target local_addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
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

                let (content_type, body) = if path.starts_with("/api/ping") {
                    ("application/json", r#"{"pong":true}"#.to_string())
                } else {
                    (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head>
  <title>Debug Target</title>
  <meta http-equiv="refresh" content="999;url=https://evil.example/redirect">
  <base href="javascript:alert(0)">
</head>
<body onload="alert(1)">
  <main id="hero" class="banner" style="width: 320px; height: 120px;">Hero Box</main>
  <a href="javascript:alert(2)" onclick="steal()">Dangerous Link</a>
  <a href="/next">Safe Relative Link</a>
  <script>
    console.log('hello-console', 42);
    console.warn('warn-msg');
    document.cookie = 'dbg_c=1; path=/';
    fetch('/api/ping');
  </script>
  <script>
    throw new Error('sync-boom');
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
async fn test_debug_inspector_ui_diagnostics_preview_ws_and_auth() {
    let (target_addr, target_handle) = spawn_debug_target_server().await;
    let token = "dbg-secret-token";
    let mut server = TestServer::start("debug_e2e", 4, Some(token.to_string()), Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // 1. `/health` advertises `debug_enabled: true`
    let (status, health) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["debug_enabled"], true);

    // 2. `/ui`, `/ui/`, and embedded static assets serve unauthenticated shell with strict headers
    for path in ["/ui", "/ui/"] {
        let (status, headers, body) =
            http_raw_response(Method::GET, &format!("{base}{path}"), None, None, None).await;
        assert_eq!(status, StatusCode::OK, "expected 200 for {path}");
        assert!(
            headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(
            headers["content-security-policy"],
            UI_CONTENT_SECURITY_POLICY
        );
        let html = String::from_utf8(body).expect("utf-8 index.html");
        assert!(html.contains("/ui/assets/app.js"));
        assert!(html.contains("/ui/assets/styles.css"));
        assert!(html.contains("/ui/assets/favicon.png"));
        assert!(html.contains("/ui/assets/logo.png"));
        assert!(html.contains("browser-tab-list"));
        assert!(html.contains("btn-new-tab"));
    }

    for (asset, expected_ct) in [
        ("styles.css", "text/css"),
        ("app.js", "application/javascript"),
        ("tabs.js", "application/javascript"),
        ("inspector.js", "application/javascript"),
        ("preview.js", "application/javascript"),
        ("logo.png", "image/png"),
        ("favicon.png", "image/png"),
    ] {
        let (status, headers, body) = http_raw_response(
            Method::GET,
            &format!("{base}/ui/assets/{asset}"),
            None,
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "expected 200 for {asset}");
        assert!(
            headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with(expected_ct)
        );
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert_eq!(headers["cache-control"], "no-store");
        assert!(!body.is_empty());
        if asset.ends_with(".png") {
            assert!(
                body.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{asset} must start with valid PNG magic bytes"
            );
        }
    }

    // Unknown or traversal asset names return uniform 404 JSON error
    let (status, missing_asset) = http_json(
        Method::GET,
        &format!("{base}/ui/assets/nonexistent.js"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_asset["error"]["code"], "not_found");

    // 3. Create instance & verify Bearer auth protects `/diagnostics` and `/preview`
    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    for suffix in ["diagnostics", "preview"] {
        let (status, unauth) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/{suffix}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(unauth["error"]["code"], "unauthorized");

        // Authenticated before first navigate -> 409 no_page
        let (status, no_page) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/{suffix}"),
            Some(token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(no_page["error"]["code"], "no_page");
    }

    // 4. Navigate to mock debug target
    let target_url = format!("http://{target_addr}/debug-page");
    let (status, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        Some(token),
        Some(json!({ "url": target_url, "max_iterations": 5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate: {nav}");
    assert_eq!(nav["title"], "Debug Target");

    // Emit an additional console log via evaluate() to verify evaluate logs are retained too
    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        Some(token),
        Some(json!({ "script": "console.info('eval-console-entry'); 'ok'" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 5. Inspect `/diagnostics`
    let (status, diag) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/diagnostics?max_boxes=50"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "diagnostics: {diag}");
    assert_eq!(diag["title"], "Debug Target");
    assert_eq!(diag["is_challenge"], false);

    let console_json = diag["console_logs"].to_string();
    assert!(
        console_json.contains("hello-console")
            && console_json.contains("warn-msg")
            && console_json.contains("eval-console-entry"),
        "expected retained page + evaluate console logs, got {console_json}"
    );
    let errors_json = diag["script_errors"].to_string();
    assert!(
        errors_json.contains("sync-boom"),
        "expected sync-boom in script_errors, got {errors_json}"
    );
    let fetch_json = diag["fetch_log"].to_string();
    assert!(
        fetch_json.contains("/api/ping"),
        "expected /api/ping in fetch_log, got {fetch_json}"
    );
    let cookie_writes_json = diag["cookie_writes"].to_string();
    assert!(
        cookie_writes_json.contains("dbg_c=1"),
        "expected dbg_c=1 in cookie_writes, got {cookie_writes_json}"
    );
    assert!(diag["dom_stats"]["element_count"].as_u64().unwrap() > 0);
    assert!(diag["dom_stats"]["html_bytes"].as_u64().unwrap() > 0);
    assert!(diag["viewport"]["inner_width"].as_f64().unwrap() > 0.0);
    assert!(diag["viewport"]["client_width"].as_f64().unwrap() > 0.0);
    let boxes = diag["layout_boxes"].as_array().expect("layout_boxes array");
    assert!(!boxes.is_empty() && boxes.len() <= 50);
    assert!(
        boxes
            .iter()
            .any(|b| b["id"] == "hero" && b["width"].as_f64().unwrap_or(0.0) >= 300.0),
        "expected #hero layout box in {boxes:?}"
    );

    // 6. Inspect `/preview` raw HTML vs sanitized `sandbox_html`
    let (status, preview) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/preview"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview: {preview}");
    assert_eq!(preview["instance_id"], inst_id);
    assert_eq!(preview["title"], "Debug Target");
    assert_eq!(preview["base_href"], target_url);
    assert!(preview["html"].as_str().unwrap().contains("<script>"));

    let sandbox = preview["sandbox_html"].as_str().unwrap();
    let sandbox_lower = sandbox.to_ascii_lowercase();
    assert!(!sandbox_lower.contains("<script"));
    assert!(!sandbox_lower.contains("http-equiv=\"refresh\""));
    assert!(!sandbox_lower.contains("onload="));
    assert!(!sandbox_lower.contains("onclick="));
    assert!(!sandbox_lower.contains("javascript:"));
    assert!(sandbox.contains(&format!(r#"<base href="{target_url}">"#)));
    assert!(sandbox.contains("Hero Box"));
    assert!(sandbox.contains(r#"href="/next""#));

    // 7. WebSocket `debug.diagnostics`
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}?token={token}"))
            .await
            .expect("connect scoped debug ws");

    ws.send(WsMessage::Text(
        json!({
            "id": "dbg-ws-1",
            "method": "debug.diagnostics",
            "params": { "max_boxes": 25 }
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("send debug.diagnostics");
    let ws_resp: Value = match ws.next().await.unwrap().unwrap() {
        WsMessage::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("unexpected ws frame: {other:?}"),
    };
    assert_eq!(ws_resp["id"], "dbg-ws-1");
    assert_eq!(ws_resp["ok"], true, "ws debug.diagnostics: {ws_resp}");
    assert_eq!(ws_resp["result"]["title"], "Debug Target");
    assert!(ws_resp["result"]["layout_boxes"].as_array().unwrap().len() <= 25);

    let _ = ws.close(None).await;
    server.stop().await;
    target_handle.abort();
}
