//! Cross-tab `BroadcastChannel` and user-activated `window.open()` /
//! `opener.postMessage()` end-to-end REST tests for `chromia_manager`.

use crate::fixtures::{TestServer, http_json};
use crate::tab_tests::spawn_multi_tab_target_server;
use http::{Method, StatusCode};
use serde_json::{Value, json};

async fn poll_tab_eval(base: &str, inst_id: &str, tab_id: &str, script: &str, expected: &str) {
    let url = format!("{base}/api/v1/instances/{inst_id}/tabs/{tab_id}/evaluate");
    let mut last = String::new();
    for _ in 0..40 {
        let (st, body) =
            http_json(Method::POST, &url, None, Some(json!({ "script": script }))).await;
        if st == StatusCode::OK {
            last = body["result"].as_str().unwrap_or_default().to_string();
            if last == expected {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("tab {tab_id} eval `{script}` timed out: expected {expected:?}, got {last:?}");
}

#[tokio::test]
async fn test_rest_cross_tab_broadcast_channel_and_window_open() {
    let (target_addr, target_handle) = spawn_multi_tab_target_server().await;
    let mut server = TestServer::start("tabs_xmsg", 4, None, Vec::new()).await;
    let base = server.base_http();

    let (status, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_macos", "max_tabs": 4 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = inst["id"].as_str().expect("instance id").to_string();

    // 1. Navigate tab-1 to /opener and open tab-2 on the same origin (/tab-beta)
    let opener_url = format!("http://{target_addr}/opener");
    let beta_url = format!("http://{target_addr}/tab-beta");
    let (st, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/navigate"),
        None,
        Some(json!({ "url": opener_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "navigate opener: {nav}");

    let (st, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        Some(json!({ "url": beta_url, "activate": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create tab-2: {tab2}");
    let tab2_id = tab2["tab_id"].as_str().unwrap().to_string();

    // 2. Cross-tab BroadcastChannel message from tab-2 reaches tab-1
    let (st, bc_send) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/evaluate"),
        None,
        Some(json!({
            "script": "const ch = new BroadcastChannel('srv-sync'); ch.postMessage('hello-from-beta'); ch.close(); 'sent'"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bc send: {bc_send}");
    poll_tab_eval(
        &base,
        &inst_id,
        "tab-1",
        "window.bcLog.join(',')",
        "hello-from-beta",
    )
    .await;

    // 3. window.open() from tab-1 (after user activation click) spawns popup visible in GET /tabs
    let (st, clk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/click"),
        None,
        Some(json!({ "selector": "#open-btn", "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "activate tab-1: {clk}");

    let (st, opened) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/evaluate"),
        None,
        Some(json!({
            "script": "window.childWin = window.open('/popup', 'auth-popup'); String(Boolean(window.childWin))"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "window.open: {opened}");
    assert_eq!(opened["result"], "true");

    let mut popup_tab: Option<Value> = None;
    for _ in 0..40 {
        let (st, list) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/tabs"),
            None,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if let Some(found) = list["tabs"].as_array().and_then(|arr| {
            arr.iter()
                .find(|t| t["opener_tab_id"] == "tab-1" && t["title"] == "Popup Tab")
        }) {
            popup_tab = Some(found.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let popup = popup_tab.expect("popup tab opened via window.open() visible in GET /tabs");
    let popup_id = popup["tab_id"].as_str().unwrap().to_string();
    assert_eq!(popup["opener_tab_id"], "tab-1");
    assert_eq!(popup["name"], "auth-popup");

    // 4. Bidirectional opener.postMessage() <-> event.source.postMessage() round-trip
    poll_tab_eval(
        &base,
        &inst_id,
        "tab-1",
        "window.msgLog.join(',')",
        "popup-ready@true",
    )
    .await;
    poll_tab_eval(
        &base,
        &inst_id,
        &popup_id,
        "window.popMsgs.join(',')",
        "opener-ack",
    )
    .await;

    server.stop().await;
    target_handle.abort();
}
