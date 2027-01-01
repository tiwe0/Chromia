//! Wave 3 end-to-end tests for `chromia_manager`:
//! - REST & WebSocket `evaluate` / `tab.evaluate` with `await_promise` (`awaitPromise` alias),
//!   rejected Promise handling, `timeout_ms` validation/timeout, and tab-state preservation.
//! - Pre-commit and post-commit (`wait_for_spa`) navigation timeout tab-state preservation
//!   across `GET /tabs`, `/evaluate`, `/query`, and (`--features debug`) `/diagnostics` + `/preview`.
//! - Heartbeat/SSE-tolerant `wait_for_network_idle_ms` and `network_idle_max_inflight` over REST & WS.

use crate::fixtures::{TestServer, http_json, spawn_tarpit_server};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Local HTTP/1.1 fixture server for Wave 3 async eval, partial-render timeout,
/// and SSE/long-poll `networkidle` tests.
async fn spawn_wave3_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind wave3 target");
    let addr = listener.local_addr().expect("wave3 local_addr");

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

                if path == "/events" || path == "/hold" {
                    // Keep the HTTP stream open well past our test timeout to simulate
                    // an SSE event stream or a long-lived background heartbeat/poll.
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    let body = "data: ping\n\n";
                    let ct = if path == "/events" {
                        "text/event-stream"
                    } else {
                        "application/json"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let (ct, body) = match path {
                    "/api/async-data" => ("application/json", r#"{"answer":42}"#.to_string()),
                    "/page-one" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html><html><head><title>Page One</title>
                        <style>svg{display:block;color:red}</style></head><body>
                        <h1>Example Domain</h1>
                        <p id="marker">first-page-marker</p>
                        <p>This domain is for use in documentation examples.</p>
                        <noscript>noscript-fallback-hidden</noscript>
                        <template><p>template-secret</p></template>
                        <script>window.__tag = 'page-one';</script>
                        </body></html>"#
                            .to_string(),
                    ),
                    "/partial-page" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html><html><head><title>Partial Commit</title></head><body>
                        <div id="committed">rendered-body</div>
                        <script>window.__partial = 'committed-ok';</script>
                        </body></html>"#
                            .to_string(),
                    ),
                    "/sse-page" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html><html><head><title>SSE Page</title></head><body>
                        <div id="ready">sse-ok</div>
                        <script>
                          fetch('/events', { headers: { Accept: 'text/event-stream' } }).catch(() => {});
                        </script>
                        </body></html>"#
                            .to_string(),
                    ),
                    "/poll-page" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html><html><head><title>Poll Page</title></head><body>
                        <div id="ready">poll-ok</div>
                        <script>
                          fetch('/hold').catch(() => {});
                        </script>
                        </body></html>"#
                            .to_string(),
                    ),
                    _ => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html><html><head><title>Eval Target</title></head><body>
                        <div id="root">eval-ready</div>
                        </body></html>"#
                            .to_string(),
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

async fn ws_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    ws.send(WsMessage::Text(
        json!({ "id": id, "method": method, "params": params })
            .to_string()
            .into(),
    ))
    .await
    .expect("ws send");
    match ws.next().await.expect("ws frame").expect("ws ok") {
        WsMessage::Text(txt) => serde_json::from_str(&txt).expect("valid ws json"),
        other => panic!("unexpected ws frame: {other:?}"),
    }
}

#[tokio::test]
async fn test_rest_and_ws_evaluate_await_promise_and_timeout_preservation() {
    let (target_addr, target_handle) = spawn_wave3_target_server().await;
    let mut server = TestServer::start("wave3_eval_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // Verify Debug UI exposes the CSP-safe Await Promise checkbox when debug feature is enabled.
    #[cfg(feature = "debug")]
    {
        let (status, _hdrs, body) = crate::fixtures::http_raw_response(
            Method::GET,
            &format!("{base}/ui"),
            None,
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let html = String::from_utf8(body).expect("utf-8 ui html");
        assert!(
            html.contains("repl-await-promise"),
            "Debug UI REPL should render Await Promise checkbox"
        );
        let (js_status, _js_hdrs, js_body) = crate::fixtures::http_raw_response(
            Method::GET,
            &format!("{base}/ui/assets/app.js"),
            None,
            None,
            None,
        )
        .await;
        assert_eq!(js_status, StatusCode::OK);
        let app_js = String::from_utf8(js_body).expect("utf-8 app.js");
        assert!(app_js.contains("await_promise"));
    }

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {created}");
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    let (status, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({ "url": format!("http://{target_addr}/eval") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate: {nav}");
    assert_eq!(nav["title"], "Eval Target");

    // 1. Default `await_promise: false` keeps backward-compatible `[object Promise]`.
    let (status, raw_p) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({ "script": "Promise.resolve('sync-compat')" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "default eval: {raw_p}");
    assert_eq!(raw_p["result"], "[object Promise]");

    // 2. REST `await_promise: true` awaits async fetch() + JSON chain.
    let (status, fetched) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({
            "script": "fetch('/api/async-data').then(r => r.json()).then(d => 'val=' + d.answer)",
            "await_promise": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "await_promise fetch: {fetched}");
    assert_eq!(fetched["result"], "val=42");

    // 3. REST camelCase alias `awaitPromise: true` + timer-resolved Promise + sync value.
    let (status, alias_res) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({
            "script": "new Promise(r => setTimeout(() => r('alias-ok'), 30))",
            "awaitPromise": true,
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "awaitPromise alias: {alias_res}");
    assert_eq!(alias_res["result"], "alias-ok");

    let (status, sync_res) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({ "script": "20 + 22", "await_promise": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sync_res["result"], "42");

    // 4. Rejected Promise returns 502 `engine_error` containing rejection message.
    let (status, rej) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({
            "script": "Promise.reject(new Error('boom-async'))",
            "await_promise": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "rejected promise: {rej}");
    assert_eq!(rej["error"]["code"], "engine_error");
    assert!(
        rej["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("boom-async"),
        "expected boom-async in error: {rej}"
    );

    // 5. Validation bounds: `timeout_ms: 0` and `> 120_000` return 400 `invalid_timeout_ms`.
    for bad_ms in [0u64, 120_001u64] {
        let (status, err) = http_json(
            Method::POST,
            &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
            None,
            Some(json!({
                "script": "1",
                "await_promise": true,
                "timeout_ms": bad_ms
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "bad_ms={bad_ms}: {err}");
        assert_eq!(err["error"]["code"], "invalid_timeout_ms");
    }

    // 6. Pending Promise timeout returns 504 promptly AND preserves page state.
    let started = Instant::now();
    let (status, timed_out) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({
            "script": "new Promise(() => {})",
            "await_promise": true,
            "timeout_ms": 250
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "eval timeout: {timed_out}"
    );
    assert_eq!(timed_out["error"]["code"], "evaluate_timeout");
    let eval_msg = timed_out["error"]["message"].as_str().unwrap_or("");
    assert_eq!(
        eval_msg.matches("timed out").count(),
        1,
        "eval timeout message must not double-nest: {eval_msg}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "250ms eval timeout took {:?}",
        started.elapsed()
    );

    let (status, after_timeout) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({ "script": "document.title" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "page preserved after eval timeout: {after_timeout}"
    );
    assert_eq!(after_timeout["result"], "Eval Target");

    // 7. Tab-scoped REST & WebSocket `page.evaluate` / `tab.evaluate` with `awaitPromise`.
    let (status, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        Some(json!({ "url": format!("http://{target_addr}/eval"), "activate": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create tab2: {tab2}");
    let tab2_id = tab2["tab_id"].as_str().expect("tab2 id").to_string();

    let (status, tab_eval) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/evaluate"),
        None,
        Some(json!({
            "script": "new Promise(r => setTimeout(() => r('tab2-async'), 25))",
            "awaitPromise": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tab2 REST eval: {tab_eval}");
    assert_eq!(tab_eval["result"], "tab2-async");

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
        .await
        .expect("connect ws");

    let ws_page_eval = ws_rpc(
        &mut ws,
        "ev-1",
        "page.evaluate",
        json!({
            "script": "Promise.resolve('ws-page-ok')",
            "await_promise": true
        }),
    )
    .await;
    assert_eq!(ws_page_eval["ok"], true, "ws page.evaluate: {ws_page_eval}");
    assert_eq!(ws_page_eval["result"]["result"], "ws-page-ok");

    let ws_tab_eval = ws_rpc(
        &mut ws,
        "ev-2",
        "tab.evaluate",
        json!({
            "tab_id": tab2_id,
            "script": "new Promise(r => setTimeout(() => r('ws-tab2-ok'), 20))",
            "awaitPromise": true
        }),
    )
    .await;
    assert_eq!(ws_tab_eval["ok"], true, "ws tab.evaluate: {ws_tab_eval}");
    assert_eq!(ws_tab_eval["result"]["result"], "ws-tab2-ok");

    let ws_tab_timeout = ws_rpc(
        &mut ws,
        "ev-3",
        "tab.evaluate",
        json!({
            "tab_id": tab2_id,
            "script": "new Promise(() => {})",
            "await_promise": true,
            "timeout_ms": 200
        }),
    )
    .await;
    assert_eq!(
        ws_tab_timeout["ok"], false,
        "ws eval timeout: {ws_tab_timeout}"
    );
    assert_eq!(ws_tab_timeout["error"]["code"], "evaluate_timeout");

    let ws_tab_after = ws_rpc(
        &mut ws,
        "ev-4",
        "tab.evaluate",
        json!({ "tab_id": tab2_id, "script": "document.getElementById('root').textContent" }),
    )
    .await;
    assert_eq!(ws_tab_after["ok"], true, "ws tab preserved: {ws_tab_after}");
    assert_eq!(ws_tab_after["result"]["result"], "eval-ready");

    let _ = ws.close(None).await;
    server.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn test_navigation_timeout_preserves_pre_commit_and_post_commit_tab_state() {
    let (target_addr, target_handle) = spawn_wave3_target_server().await;
    let (tarpit_addr, _accepted, tarpit_handle) = spawn_tarpit_server().await;
    let mut server = TestServer::start("wave3_preserve_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    // 1. Load initial page ("Page One").
    let url_one = format!("http://{target_addr}/page-one");
    let (status, nav1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({ "url": url_one })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "nav1: {nav1}");
    assert_eq!(nav1["title"], "Page One");
    assert_eq!(
        nav1["verdict"], "pass",
        "minimal static page verdict: {nav1}"
    );
    let nav1_text = nav1["text"].as_str().unwrap_or("");
    assert!(nav1_text.contains("Example Domain") && nav1_text.contains("first-page-marker"));
    for leaked in [
        "svg{display:block",
        "window.__tag",
        "noscript-fallback-hidden",
        "template-secret",
    ] {
        assert!(
            !nav1_text.contains(leaked),
            "REST navigate text must strip non-visible tag '{leaked}': {nav1_text}"
        );
    }

    // 2. Pre-commit navigation timeout against tarpit -> 504, PRIOR page preserved!
    let (status, pre_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{tarpit_addr}/hang"),
            "timeout_ms": 400
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "pre-commit timeout: {pre_err}"
    );
    assert_eq!(pre_err["error"]["code"], "navigation_timeout");
    let pre_msg = pre_err["error"]["message"].as_str().unwrap_or("");
    assert_eq!(
        pre_msg.matches("timed out").count(),
        1,
        "pre-commit timeout message must not double-nest: {pre_msg}"
    );

    let (status, tabs_pre) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tabs_pre["tabs"][0]["title"], "Page One");
    assert_eq!(tabs_pre["tabs"][0]["url"], url_one);

    let (status, eval_pre) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({ "script": "window.__tag" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "eval after pre-commit timeout: {eval_pre}"
    );
    assert_eq!(eval_pre["result"], "page-one");

    let (status, query_pre) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/query"),
        None,
        Some(json!({ "selector": "#marker" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(query_pre["text"], "first-page-marker");

    #[cfg(feature = "debug")]
    {
        let (status, diag_pre) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/diagnostics"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "diag pre: {diag_pre}");
        assert_eq!(diag_pre["title"], "Page One");

        let (status, prev_pre) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/preview"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "preview pre: {prev_pre}");
        assert!(
            prev_pre["html"]
                .as_str()
                .unwrap_or("")
                .contains("first-page-marker")
        );
    }

    // 3. Post-commit `wait_for_spa` timeout -> 504, PARTIALLY RENDERED new page installed!
    let url_partial = format!("http://{target_addr}/partial-page");
    let (status, post_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": url_partial,
            "wait_for_selector": "#never-appears",
            "timeout_ms": 1200
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "post-commit timeout: {post_err}"
    );
    assert_eq!(post_err["error"]["code"], "navigation_timeout");
    let post_msg = post_err["error"]["message"].as_str().unwrap_or("");
    assert_eq!(
        post_msg.matches("timed out").count(),
        1,
        "post-commit timeout message must not double-nest: {post_msg}"
    );

    let (status, tabs_post) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tabs_post["tabs"][0]["title"], "Partial Commit");
    assert_eq!(tabs_post["tabs"][0]["url"], url_partial);

    let (status, eval_post) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        None,
        Some(json!({ "script": "window.__partial" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "eval after post-commit timeout: {eval_post}"
    );
    assert_eq!(eval_post["result"], "committed-ok");

    let (status, query_post) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/query"),
        None,
        Some(json!({ "selector": "#committed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(query_post["text"], "rendered-body");

    #[cfg(feature = "debug")]
    {
        let (status, diag_post) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/diagnostics"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "diag post: {diag_post}");
        assert_eq!(diag_post["title"], "Partial Commit");

        let (status, prev_post) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/preview"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "preview post: {prev_post}");
        assert!(
            prev_post["html"]
                .as_str()
                .unwrap_or("")
                .contains("rendered-body")
        );
    }

    server.stop().await;
    tarpit_handle.abort();
    target_handle.abort();
}

#[tokio::test]
async fn test_networkidle_tolerates_sse_and_network_idle_max_inflight() {
    let (target_addr, target_handle) = spawn_wave3_target_server().await;
    let mut server = TestServer::start("wave3_netidle_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_linux" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    // 1. SSE (`Accept: text/event-stream`) never deadlocks strict `networkidle0`.
    let started_sse = Instant::now();
    let (status, sse_nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/sse-page"),
            "wait_for_network_idle_ms": 250,
            "timeout_ms": 4000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "SSE networkidle failed: {sse_nav}");
    assert_eq!(sse_nav["title"], "SSE Page");
    assert!(
        started_sse.elapsed() < Duration::from_secs(3),
        "SSE networkidle should settle well before 15s stream ends, took {:?}",
        started_sse.elapsed()
    );

    // 2. Non-SSE background poll settles cleanly when `network_idle_max_inflight: 1` (REST).
    let started_poll = Instant::now();
    let (status, poll_nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/poll-page"),
            "wait_for_network_idle_ms": 250,
            "network_idle_max_inflight": 1,
            "timeout_ms": 4000
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "REST poll networkidle failed: {poll_nav}"
    );
    assert_eq!(poll_nav["title"], "Poll Page");
    assert!(
        started_poll.elapsed() < Duration::from_secs(3),
        "REST network_idle_max_inflight=1 took {:?}",
        started_poll.elapsed()
    );

    // 3. Same `network_idle_max_inflight` works over WebSocket `page.navigate`.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
        .await
        .expect("connect ws");
    let ws_poll = ws_rpc(
        &mut ws,
        "ni-1",
        "page.navigate",
        json!({
            "url": format!("http://{target_addr}/poll-page"),
            "wait_for_network_idle_ms": 250,
            "network_idle_max_inflight": 1,
            "timeout_ms": 4000
        }),
    )
    .await;
    assert_eq!(ws_poll["ok"], true, "WS poll networkidle failed: {ws_poll}");
    assert_eq!(ws_poll["result"]["title"], "Poll Page");

    let _ = ws.close(None).await;
    server.stop().await;
    target_handle.abort();
}
