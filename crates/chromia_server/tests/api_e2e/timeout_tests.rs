//! Navigation timeout (`timeout_ms`), zero head-of-line blocking, and non-blocking
//! instance destruction end-to-end tests using a local TCP tarpit server.

use crate::fixtures::{TestServer, http_json, spawn_mock_target_server, spawn_tarpit_server};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[tokio::test]
async fn test_navigate_timeout_no_head_of_line_blocking_and_ws_timeout() {
    let (tarpit_addr, _accepted, tarpit_handle) = spawn_tarpit_server().await;
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let mut server = TestServer::start("timeout_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // Launch a single browser instance
    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {created}");
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    // 1. Validate `timeout_ms: 0` and absurdly large values return 400 `invalid_timeout_ms`
    let (status, zero_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "timeout_ms": 0
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(zero_err["error"]["code"], "invalid_timeout_ms");

    let (status, huge_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "timeout_ms": u64::MAX
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(huge_err["error"]["code"], "invalid_timeout_ms");

    // 2. REST navigate against tarpit with `timeout_ms: 400` returns HTTP 504 promptly
    let started = Instant::now();
    let (status, timeout_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{tarpit_addr}/slow"),
            "timeout_ms": 400
        })),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504 Gateway Timeout, got {status}: {timeout_resp}"
    );
    assert_eq!(timeout_resp["error"]["code"], "navigation_timeout");
    assert!(
        elapsed < Duration::from_secs(2),
        "expected 400ms timeout to finish in <2s, took {elapsed:?}"
    );

    // 3. Immediately navigate the SAME instance to a fast local URL -> 200 OK (no HoL blocking)
    let started_fast = Instant::now();
    let (status, fast_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "max_iterations": 5,
            "timeout_ms": 10_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "fast navigate: {fast_resp}");
    assert_eq!(fast_resp["title"], "E2E App");
    assert!(
        started_fast.elapsed() < Duration::from_secs(5),
        "fast follow-up navigate took too long: {:?}",
        started_fast.elapsed()
    );

    // 4. WebSocket `page.navigate` timeout + immediate fast recovery on the SAME instance
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
        .await
        .expect("connect scoped ws");

    let ws_started = Instant::now();
    ws.send(WsMessage::Text(
        json!({
            "id": "ws-t1",
            "method": "page.navigate",
            "params": {
                "url": format!("http://{tarpit_addr}/ws-slow"),
                "timeout_ms": 400
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("ws send timeout nav");
    let ws_timeout: Value = match ws.next().await.unwrap().unwrap() {
        WsMessage::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("unexpected ws frame: {other:?}"),
    };
    assert_eq!(ws_timeout["id"], "ws-t1");
    assert_eq!(ws_timeout["ok"], false);
    assert_eq!(ws_timeout["error"]["code"], "navigation_timeout");
    assert!(
        ws_started.elapsed() < Duration::from_secs(2),
        "WS 400ms timeout took too long: {:?}",
        ws_started.elapsed()
    );

    ws.send(WsMessage::Text(
        json!({
            "id": "ws-t2",
            "method": "page.navigate",
            "params": {
                "url": format!("http://{target_addr}/verify"),
                "max_iterations": 5,
                "timeout_ms": 10_000
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("ws send fast nav");
    let ws_fast: Value = match ws.next().await.unwrap().unwrap() {
        WsMessage::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("unexpected ws frame: {other:?}"),
    };
    assert_eq!(ws_fast["id"], "ws-t2");
    assert_eq!(ws_fast["ok"], true, "WS fast follow-up failed: {ws_fast}");
    assert_eq!(ws_fast["result"]["title"], "E2E Verify");

    let _ = ws.close(None).await;
    server.stop().await;
    tarpit_handle.abort();
    target_handle.abort();
}

#[tokio::test]
async fn test_destroy_instance_cancels_inflight_tarpit_navigate() {
    let (tarpit_addr, accepted, tarpit_handle) = spawn_tarpit_server().await;
    let mut server = TestServer::start("destroy_cancel_e2e", 4, None, Vec::new()).await;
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

    // Register notification listener BEFORE firing the slow request so we cannot miss it.
    let conn_accepted = accepted.notified();

    // Start a long-timeout navigate against the tarpit server in a background task.
    let nav_url = format!("{base}/api/v1/instances/{inst_id}/navigate");
    let slow_target = format!("http://{tarpit_addr}/hang");
    let nav_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &nav_url,
            None,
            Some(json!({
                "url": slow_target,
                "timeout_ms": 25_000
            })),
        )
        .await
    });

    // Wait until the tarpit server has accepted the navigation's TCP connection.
    tokio::time::timeout(Duration::from_secs(3), conn_accepted)
        .await
        .expect("tarpit server should accept navigation TCP connection promptly");

    // Destroying the instance must cancel the stalled navigate and return promptly (<2s).
    let destroy_started = Instant::now();
    let (status, destroy_resp) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/{inst_id}"),
        None,
        None,
    )
    .await;
    let destroy_elapsed = destroy_started.elapsed();
    assert_eq!(status, StatusCode::OK, "destroy failed: {destroy_resp}");
    assert_eq!(destroy_resp["destroyed"], true);
    assert!(
        destroy_elapsed < Duration::from_secs(2),
        "DELETE /instances/{inst_id} hung behind stalled navigate: took {destroy_elapsed:?}"
    );

    // The in-flight navigate request must also finish promptly with cancellation/error status.
    let (nav_status, nav_body) = tokio::time::timeout(Duration::from_secs(2), nav_task)
        .await
        .expect("in-flight navigate must exit promptly after instance destroy")
        .expect("navigate task join");
    assert_eq!(
        nav_status,
        StatusCode::CONFLICT,
        "expected 409 navigation_cancelled on destroyed instance, got {nav_status}: {nav_body}"
    );
    assert_eq!(nav_body["error"]["code"], "navigation_cancelled");

    server.stop().await;
    tarpit_handle.abort();
}
