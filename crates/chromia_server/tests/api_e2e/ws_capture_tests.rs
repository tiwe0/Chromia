//! End-to-end tests for Wave II WebSocket bypass capture
//! (`GET /network/ws/captured`, `POST /wait_for_ws_frame`, `PUT /network/rules`
//! with `ws_capture_rules`, WebSocket URL blocking + `allow_url_patterns`) across
//! REST, WebSocket JSON-RPC (`/ws` & `/ws/instances/{id}`), Bearer auth,
//! `504 wait_timeout`, and `DELETE /instances/{id}` cancellation.

use crate::fixtures::{TestServer, http_json};
use crate::wave_a_fixture::ws_rpc;
use crate::ws_capture_fixture::WsTargetFixture;
use http::{Method, StatusCode};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test]
async fn wave2_rest_ws_capture_wait_policy_and_stats_e2e() {
    let target = WsTargetFixture::start().await;
    let mut srv = TestServer::start("wave2_rest", 4, None, vec![]).await;
    let base = srv.base_http();

    // 1. Launch instance with ws_capture_rules and WS URL block + allow override.
    let (st, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "instance_id": "wave2-rest",
            "preset": "chrome_160_windows",
            "network_rules": {
                "ws_capture_rules": [{
                    "id": "ws-chat",
                    "url_pattern": { "substring": "/ws/chat" },
                    "direction": "both",
                    "include_binary": true
                }],
                "policy": {
                    "block_url_patterns": [{ "substring": "/ws/blocked" }],
                    "allow_url_patterns": [{ "substring": "/ws/blocked/allowed" }]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create instance: {inst}");

    let (st, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave2-rest/navigate"),
        None,
        Some(json!({ "url": target.page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "navigate: {nav}");

    // 2. Drive text + binary WS echo, blocked WS, and allowed override WS from JS.
    let script = format!(
        r#"new Promise((resolve, reject) => {{
            const out = {{ blockedCode: 0, allowedEcho: '', chatText: '', chatBinLen: 0 }};
            let done = 0;
            const fin = () => {{ if (++done === 3) resolve(JSON.stringify(out)); }};

            const ws1 = new WebSocket({chat:?});
            ws1.binaryType = 'arraybuffer';
            ws1.onopen = () => {{
                ws1.send('hi-rest');
                ws1.send(new Uint8Array([0x00, 0xFF, 0x10, 0xAB]));
            }};
            ws1.onmessage = (e) => {{
                if (typeof e.data === 'string') out.chatText = e.data;
                else out.chatBinLen = e.data.byteLength;
                if (out.chatText && out.chatBinLen === 4) ws1.close(1000, 'bye');
            }};
            ws1.onclose = () => fin();
            ws1.onerror = () => reject(new Error('ws1'));

            const ws2 = new WebSocket({blocked:?});
            ws2.onclose = (e) => {{ out.blockedCode = e.code; fin(); }};

            const ws3 = new WebSocket({allowed:?});
            ws3.onopen = () => ws3.send('ok-override');
            ws3.onmessage = (e) => {{ out.allowedEcho = e.data; ws3.close(1000, 'ok'); }};
            ws3.onclose = () => fin();
        }})"#,
        chat = target.ws_url("/ws/chat"),
        blocked = target.ws_url("/ws/blocked"),
        allowed = target.ws_url("/ws/blocked/allowed"),
    );
    let (st, ev) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave2-rest/evaluate"),
        None,
        Some(json!({ "script": script, "await_promise": true, "timeout_ms": 5000 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eval ws: {ev}");
    let js_out: serde_json::Value = serde_json::from_str(ev["result"].as_str().unwrap()).unwrap();
    assert_eq!(js_out["chatText"], "echo:hi-rest");
    assert_eq!(js_out["chatBinLen"], 4);
    assert_eq!(js_out["blockedCode"], 1006);
    assert_eq!(js_out["allowedEcho"], "echo:ok-override");
    assert_eq!(target.blocked_hits.load(Ordering::SeqCst), 0);

    // 3. GET /network/ws/captured with filters & drain.
    let (st, cap) = http_json(
        Method::GET,
        &format!(
            "{base}/api/v1/instances/wave2-rest/network/ws/captured?rule_id=ws-chat&direction=inbound"
        ),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws captured: {cap}");
    let frames = cap["frames"].as_array().unwrap();
    assert!(frames.len() >= 2, "expected text+binary inbound: {cap}");
    assert!(frames.iter().any(|f| f["payload_text"] == "echo:hi-rest"));
    assert!(
        frames
            .iter()
            .any(|f| f["is_binary"] == true && f["payload_base64"] == "AP8Qqw==")
    );

    let (st, drained) = http_json(
        Method::GET,
        &format!(
            "{base}/api/v1/instances/wave2-rest/network/ws/captured?rule_id=ws-chat&drain=true"
        ),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(drained["total"].as_u64().unwrap() >= 4);
    let (st, empty) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave2-rest/network/ws/captured?rule_id=ws-chat"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty["total"], 0);

    // 4. PUT /network/rules hot-reloads ws_capture_rules.
    let (st, updated) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/instances/wave2-rest/network/rules"),
        None,
        Some(json!({
            "ws_capture_rules": [{
                "id": "hot-rule",
                "url_pattern": { "substring": "/ws/hot" },
                "direction": "outbound"
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT rules: {updated}");
    assert_eq!(updated["rules"]["ws_capture_rules"][0]["id"], "hot-rule");

    // 5. POST /wait_for_ws_frame catches concurrent delayed server push + 504/400 errors.
    let wait_url = format!("{base}/api/v1/instances/wave2-rest/wait_for_ws_frame");
    let wait_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &wait_url,
            None,
            Some(json!({
                "url_pattern": { "substring": "/ws/delayed" },
                "direction": "inbound",
                "payload_pattern": { "substring": "live_ws" },
                "timeout_ms": 5000
            })),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let delayed_script = format!(
        "new Promise(r => {{ const w = new WebSocket({url:?}); w.onclose = () => r('closed'); }})",
        url = target.ws_url("/ws/delayed"),
    );
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave2-rest/evaluate"),
        None,
        Some(json!({ "script": delayed_script, "await_promise": true, "timeout_ms": 5000 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (wait_st, waited) = wait_task.await.expect("wait task");
    assert_eq!(wait_st, StatusCode::OK, "wait_for_ws_frame: {waited}");
    assert_eq!(waited["direction"], "inbound");
    assert!(
        waited["payload_text"]
            .as_str()
            .unwrap()
            .contains("\"id\":77")
    );

    let (st, timeout_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave2-rest/wait_for_ws_frame"),
        None,
        Some(json!({ "url_pattern": { "substring": "/ws/never" }, "timeout_ms": 80 })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504 wait_timeout: {timeout_err}"
    );
    assert_eq!(timeout_err["error"]["code"], "wait_timeout");

    let (st, bad_wait) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave2-rest/wait_for_ws_frame"),
        None,
        Some(json!({ "timeout_ms": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(bad_wait["error"]["code"], "invalid_timeout_ms");

    // 6. GET /network/stats reflects WS blocking and frame bytes.
    let (st, stats) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave2-rest/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "stats: {stats}");
    assert!(stats["requests_blocked"].as_u64().unwrap() >= 1);
    assert!(stats["bytes_tx"].as_u64().unwrap() > 0);
    assert!(stats["bytes_rx"].as_u64().unwrap() > 0);

    srv.stop().await;
    target.abort();
}

#[tokio::test]
async fn wave2_ws_rpc_multiplex_and_instance_scoped_e2e() {
    let target = WsTargetFixture::start().await;
    let mut srv = TestServer::start("wave2_ws_rpc", 4, None, vec![]).await;
    let base_ws = srv.base_ws();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{base_ws}/ws"))
        .await
        .expect("connect /ws");

    let created = ws_rpc(
        &mut ws,
        "c1",
        "instance.create",
        json!({ "instance_id": "wave2-rpc", "preset": "chrome_160_macos" }),
    )
    .await;
    assert_eq!(created["ok"], true, "create: {created}");

    let set_r = ws_rpc(
        &mut ws,
        "r1",
        "network.set_rules",
        json!({
            "instance_id": "wave2-rpc",
            "ws_capture_rules": [{
                "id": "rpc-chat",
                "url_pattern": { "substring": "/ws/rpc" }
            }]
        }),
    )
    .await;
    assert_eq!(set_r["ok"], true, "set_rules: {set_r}");
    assert_eq!(
        set_r["result"]["rules"]["ws_capture_rules"][0]["id"],
        "rpc-chat"
    );

    let nav = ws_rpc(
        &mut ws,
        "n1",
        "page.navigate",
        json!({ "instance_id": "wave2-rpc", "url": target.page_url }),
    )
    .await;
    assert_eq!(nav["ok"], true, "navigate: {nav}");

    let send_script = format!(
        "new Promise(r => {{ const w = new WebSocket({url:?}); w.onopen = () => w.send('hello-rpc'); w.onmessage = e => {{ w.close(1000, 'ok'); r(e.data); }}; }})",
        url = target.ws_url("/ws/rpc"),
    );
    let ev = ws_rpc(
        &mut ws,
        "e1",
        "page.evaluate",
        json!({ "instance_id": "wave2-rpc", "script": send_script, "await_promise": true }),
    )
    .await;
    assert_eq!(ev["ok"], true, "eval: {ev}");

    let (mut ws_inst, _) =
        tokio_tungstenite::connect_async(format!("{base_ws}/ws/instances/wave2-rpc"))
            .await
            .expect("connect /ws/instances/wave2-rpc");

    let waited = ws_rpc(
        &mut ws_inst,
        "w1",
        "network.wait_for_ws_frame",
        json!({ "rule_id": "rpc-chat", "direction": "inbound", "timeout_ms": 2000 }),
    )
    .await;
    assert_eq!(waited["ok"], true, "wait_for_ws_frame: {waited}");
    assert_eq!(waited["result"]["payload_text"], "echo:hello-rpc");

    let timed_out = ws_rpc(
        &mut ws_inst,
        "w2",
        "network.wait_for_ws_frame",
        json!({ "url_pattern": { "substring": "/ws/none" }, "timeout_ms": 60 }),
    )
    .await;
    assert_eq!(timed_out["ok"], false);
    assert_eq!(timed_out["error"]["code"], "wait_timeout");

    let captured = ws_rpc(
        &mut ws_inst,
        "cap1",
        "network.ws_captured",
        json!({ "rule_id": "rpc-chat", "drain": true }),
    )
    .await;
    assert_eq!(captured["ok"], true, "ws_captured: {captured}");
    assert!(captured["result"]["total"].as_u64().unwrap() >= 2);

    let _ = ws_inst.close(None).await;
    let _ = ws.close(None).await;
    srv.stop().await;
    target.abort();
}

#[tokio::test]
async fn wave2_auth_guards_404_and_destroy_cancels_wait_for_ws_frame() {
    let mut srv =
        TestServer::start("wave2_auth", 4, Some("wave2-secret".to_string()), vec![]).await;
    let base = srv.base_http();
    let tok = Some("wave2-secret");

    for (method, url, body) in [
        (
            Method::GET,
            format!("{base}/api/v1/instances/missing/network/ws/captured"),
            None,
        ),
        (
            Method::POST,
            format!("{base}/api/v1/instances/missing/wait_for_ws_frame"),
            Some(json!({ "rule_id": "x" })),
        ),
    ] {
        let (st, err) = http_json(method.clone(), &url, None, body.clone()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {url} must 401");
        assert_eq!(err["error"]["code"], "unauthorized");

        let (st, err) = http_json(method.clone(), &url, tok, body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{method} {url} must 404");
        assert_eq!(err["error"]["code"], "not_found");
    }

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        tok,
        Some(json!({ "instance_id": "cancel-ws-wait", "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let wait_url = format!("{base}/api/v1/instances/cancel-ws-wait/wait_for_ws_frame");
    let wait_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &wait_url,
            Some("wave2-secret"),
            Some(json!({ "url_pattern": { "substring": "/ws/never" }, "timeout_ms": 30000 })),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (st, del) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/cancel-ws-wait"),
        tok,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "destroy failed: {del}");

    let (wait_st, wait_err) = tokio::time::timeout(Duration::from_secs(3), wait_task)
        .await
        .expect("wait_for_ws_frame must cancel promptly on destroy")
        .expect("join wait task");
    assert_eq!(
        wait_st,
        StatusCode::CONFLICT,
        "expected 409 cancelled: {wait_err}"
    );
    assert_eq!(wait_err["error"]["code"], "navigation_cancelled");

    srv.stop().await;
}
