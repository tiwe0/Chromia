//! End-to-end tests for Wave A network capture, `wait_for_response`,
//! `APIRequestContext` (`POST /request` / `http.request`), resource blocking &
//! mocking (`PUT /network/rules`), and `BandwidthMeter` (`GET /network/stats`)
//! across REST, WebSocket (`/ws` and `/ws/instances/{id}`), Bearer auth, and
//! instance-destroy cancellation.

use crate::fixtures::{TestServer, http_json};
use crate::wave_a_fixture::{spawn_wave_a_target_server, ws_rpc};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test]
async fn wave_a_rest_capture_block_mock_wait_request_and_stats_e2e() {
    let (target_addr, hits, target_handle) = spawn_wave_a_target_server().await;
    let target_base = format!("http://{target_addr}");
    let mut srv = TestServer::start("wave_a_rest", 4, None, vec![]).await;
    let base = srv.base_http();

    // 1. Launch instance with `block_resource_types: ["stylesheet"]` + initial `network_rules`
    //    (allow override for `/allowed.css`, URL block for `/api/blocked`, mock for `/api/mocked`,
    //    and capture rule for `/api/items`).
    let (st, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "instance_id": "wave-a-rest",
            "preset": "chrome_160_windows",
            "block_resource_types": ["stylesheet"],
            "network_rules": {
                "capture_rules": [
                    { "id": "items-api", "url_pattern": { "substring": "/api/items" } }
                ],
                "policy": {
                    "block_url_patterns": [{ "substring": "/api/denied" }],
                    "allow_url_patterns": [{ "substring": "/allowed.css" }],
                    "mock_responses": [{
                        "id": "mock-api",
                        "url_pattern": { "substring": "/api/mocked" },
                        "status": 200,
                        "content_type": "application/json",
                        "body": "{\"source\":\"mocked-by-policy\"}"
                    }]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create instance: {inst}");
    assert!(inst["bandwidth"].is_object());

    // 2. Navigate to /app and wait for JS fetches to complete.
    let (st, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/navigate"),
        None,
        Some(json!({
            "url": format!("{target_base}/app"),
            "wait_for_function": "window.__waveA && window.__waveA.ready === true"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "navigate failed: {nav}");

    let (st, eval) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/evaluate"),
        None,
        Some(json!({ "script": "JSON.stringify(window.__waveA)" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let page_state: Value = serde_json::from_str(eval["result"].as_str().unwrap()).unwrap();
    assert_eq!(page_state["items"]["source"], "live");
    assert_eq!(page_state["mocked"]["source"], "mocked-by-policy");
    assert_eq!(page_state["deniedFailed"], true);

    // Blocked stylesheet, blocked API, and mocked API never touch the origin;
    // allowed.css overrides `block_resource_types: ["stylesheet"]`.
    assert_eq!(hits.blocked_css.load(Ordering::SeqCst), 0);
    assert_eq!(hits.blocked_api.load(Ordering::SeqCst), 0);
    assert_eq!(hits.mocked_api.load(Ordering::SeqCst), 0);
    assert_eq!(hits.allowed_css.load(Ordering::SeqCst), 1);

    // 3. GET /network/captured returns /api/items; drain=true empties it.
    let (st, cap) = http_json(
        Method::GET,
        &format!(
            "{base}/api/v1/instances/wave-a-rest/network/captured?rule_id=items-api&since_seq=0"
        ),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "captured failed: {cap}");
    assert_eq!(cap["total"], 1);
    let ex = &cap["exchanges"][0];
    assert_eq!(ex["rule_id"], "items-api");
    assert_eq!(ex["status"], 200);
    assert!(ex["tab_id"].as_str().is_some());
    assert!(
        ex["body_text"]
            .as_str()
            .unwrap()
            .contains("\"items\":[1,2,3]")
    );

    let (st, drained) = http_json(
        Method::GET,
        &format!(
            "{base}/api/v1/instances/wave-a-rest/network/captured?rule_id=items-api&drain=true"
        ),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(drained["total"], 1);
    let (st, after_drain) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave-a-rest/network/captured?rule_id=items-api"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_drain["total"], 0);

    // 4. PUT /network/rules hot-reloads rules; GET /network/rules reads them back.
    let (st, updated_rules) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/instances/wave-a-rest/network/rules"),
        None,
        Some(json!({
            "capture_rules": [{
                "id": "submit-rule",
                "url_pattern": { "substring": "/api/submit" },
                "methods": ["POST"],
                "capture_request_headers": true,
                "capture_request_body": true
            }],
            "policy": { "block_url_patterns": [{ "substring": "/never-allow" }] }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "PUT rules failed: {updated_rules}");
    assert_eq!(
        updated_rules["rules"]["capture_rules"][0]["id"],
        "submit-rule"
    );

    let (st, fetched_rules) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave-a-rest/network/rules"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        fetched_rules["rules"]["capture_rules"][0]["id"],
        "submit-rule"
    );

    // 5. POST /wait_for_response catches concurrent delayed JS fetch + maps 504/400 errors.
    let wait_url = format!("{base}/api/v1/instances/wave-a-rest/wait_for_response");
    let wait_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &wait_url,
            None,
            Some(json!({
                "url_pattern": { "substring": "/api/delayed" },
                "status": 200,
                "timeout_ms": 5000
            })),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/evaluate"),
        None,
        Some(json!({
            "script": "fetch('/api/delayed').then(r => r.text())",
            "await_promise": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (wait_st, waited) = wait_task.await.expect("wait task join");
    assert_eq!(
        wait_st,
        StatusCode::OK,
        "wait_for_response failed: {waited}"
    );
    assert_eq!(waited["status"], 200);
    assert!(
        waited["body_text"]
            .as_str()
            .unwrap()
            .contains("\"answer\":42")
    );

    let (st, timeout_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/wait_for_response"),
        None,
        Some(json!({ "url_pattern": { "substring": "/never-fires" }, "timeout_ms": 80 })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504: {timeout_err}"
    );
    assert_eq!(timeout_err["error"]["code"], "wait_timeout");

    let (st, bad_wait) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/wait_for_response"),
        None,
        Some(json!({ "timeout_ms": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(bad_wait["error"]["code"], "invalid_timeout_ms");

    // 6. POST /request (APIRequestContext): shares HttpOnly + JS cookies, syncs Set-Cookie to tab,
    //    captures request headers/body via installed rule, handles binary base64, validates errors.
    let (st, whoami) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({ "url": format!("{target_base}/api/whoami") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET whoami failed: {whoami}");
    let whoami_json: Value = serde_json::from_str(whoami["body_text"].as_str().unwrap()).unwrap();
    let cookie_hdr = whoami_json["cookie"].as_str().unwrap();
    assert!(cookie_hdr.contains("sid=http-only-secret"));
    assert!(cookie_hdr.contains("ui=dark"));
    assert_eq!(whoami_json["sec_fetch_dest"], "empty");
    assert_eq!(whoami_json["has_ua"], true);

    let (st, set_ck) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({
            "method": "POST",
            "url": format!("{target_base}/api/set-cookie"),
            "headers": { "content-type": "application/json" },
            "body": "{\"k\":1}"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "POST set-cookie failed: {set_ck}");

    let (st, doc_ck) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/evaluate"),
        None,
        Some(json!({ "script": "document.cookie" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let js_cookie = doc_ck["result"].as_str().unwrap();
    assert!(
        js_cookie.contains("api_tok=from-api"),
        "synced cookie missing: {js_cookie}"
    );
    assert!(
        !js_cookie.contains("api_ho=secret-api"),
        "HttpOnly leaked: {js_cookie}"
    );

    let (st, sub_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({
            "method": "POST",
            "url": format!("{target_base}/api/submit"),
            "headers": { "x-custom": "wave-a-val" },
            "body": "hello-submit"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "POST submit failed: {sub_resp}");

    let (st, sub_cap) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave-a-rest/network/captured?rule_id=submit-rule"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sub_cap["total"], 1);
    assert_eq!(sub_cap["exchanges"][0]["request_body"], "hello-submit");
    assert_eq!(
        sub_cap["exchanges"][0]["request_headers"]["x-custom"],
        "wave-a-val"
    );

    let (st, bin) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({ "url": format!("{target_base}/api/binary") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "binary request failed: {bin}");
    assert_eq!(bin["is_binary"], true);
    assert!(bin["body_text"].is_null());
    assert_eq!(bin["body_base64"], "AP8Qq80=");

    let (st, bad_scheme) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({ "url": "file:///etc/passwd" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(bad_scheme["error"]["code"], "invalid_config");

    let (st, blocked_req) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/wave-a-rest/request"),
        None,
        Some(json!({ "url": format!("{target_base}/never-allow") })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(blocked_req["error"]["code"], "engine_error");

    // 7. GET /network/stats matches InstanceView.bandwidth and reflects live traffic + blocks + mocks.
    let (st, stats) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave-a-rest/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "stats failed: {stats}");
    assert_eq!(stats["instance_id"], "wave-a-rest");
    assert!(stats["bytes_rx"].as_u64().unwrap() > 0);
    assert!(stats["bytes_tx"].as_u64().unwrap() > 0);
    assert!(stats["requests_total"].as_u64().unwrap() >= 5);
    assert!(stats["requests_blocked"].as_u64().unwrap() >= 3);
    assert!(stats["requests_mocked"].as_u64().unwrap() >= 1);

    let (st, info) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/wave-a-rest"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        info["bandwidth"]["requests_mocked"],
        stats["requests_mocked"]
    );
    assert_eq!(
        info["bandwidth"]["requests_blocked"],
        stats["requests_blocked"]
    );

    srv.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn wave_a_websocket_multiplex_and_instance_scoped_rpc_e2e() {
    let (target_addr, _hits, target_handle) = spawn_wave_a_target_server().await;
    let target_base = format!("http://{target_addr}");
    let mut srv = TestServer::start("wave_a_ws", 4, None, vec![]).await;
    let base_ws = srv.base_ws();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{base_ws}/ws"))
        .await
        .expect("connect /ws");

    let created = ws_rpc(
        &mut ws,
        "c1",
        "instance.create",
        json!({
            "instance_id": "wave-a-ws",
            "preset": "chrome_160_macos",
            "block_resource_types": ["image"]
        }),
    )
    .await;
    assert_eq!(created["ok"], true, "ws create: {created}");
    assert!(created["result"]["bandwidth"].is_object());

    let set_r = ws_rpc(
        &mut ws,
        "r1",
        "network.set_rules",
        json!({
            "instance_id": "wave-a-ws",
            "capture_rules": [{ "id": "items", "url_pattern": { "substring": "/api/items" } }],
            "policy": {
                "mock_responses": [{
                    "id": "mock1",
                    "url_pattern": { "substring": "/api/mocked" },
                    "content_type": "application/json",
                    "body": "{\"ws_mock\":true}"
                }]
            }
        }),
    )
    .await;
    assert_eq!(set_r["ok"], true, "set_rules: {set_r}");

    let get_r = ws_rpc(
        &mut ws,
        "r2",
        "network.get_rules",
        json!({ "instance_id": "wave-a-ws" }),
    )
    .await;
    assert_eq!(get_r["ok"], true);
    assert_eq!(get_r["result"]["rules"]["capture_rules"][0]["id"], "items");

    let req1 = ws_rpc(
        &mut ws,
        "h1",
        "http.request",
        json!({ "instance_id": "wave-a-ws", "url": format!("{target_base}/api/items") }),
    )
    .await;
    assert_eq!(req1["ok"], true, "http.request items: {req1}");
    assert_eq!(req1["result"]["status"], 200);

    let req_mock = ws_rpc(
        &mut ws,
        "h2",
        "http.request",
        json!({ "instance_id": "wave-a-ws", "url": format!("{target_base}/api/mocked") }),
    )
    .await;
    assert_eq!(req_mock["ok"], true, "http.request mocked: {req_mock}");
    assert!(
        req_mock["result"]["body_text"]
            .as_str()
            .unwrap()
            .contains("\"ws_mock\":true")
    );

    let (mut ws_inst, _) =
        tokio_tungstenite::connect_async(format!("{base_ws}/ws/instances/wave-a-ws"))
            .await
            .expect("connect /ws/instances/wave-a-ws");

    let waited = ws_rpc(
        &mut ws_inst,
        "w1",
        "network.wait_for_response",
        json!({ "rule_id": "items", "timeout_ms": 2000 }),
    )
    .await;
    assert_eq!(waited["ok"], true, "ws wait_for_response: {waited}");
    assert_eq!(waited["result"]["rule_id"], "items");

    let timed_out = ws_rpc(
        &mut ws_inst,
        "w2",
        "network.wait_for_response",
        json!({ "url_pattern": { "substring": "/never" }, "timeout_ms": 60 }),
    )
    .await;
    assert_eq!(timed_out["ok"], false);
    assert_eq!(timed_out["error"]["code"], "wait_timeout");

    let captured = ws_rpc(
        &mut ws_inst,
        "cap1",
        "network.captured",
        json!({ "rule_id": "items", "drain": true }),
    )
    .await;
    assert_eq!(captured["ok"], true);
    assert_eq!(captured["result"]["total"], 1);

    let set_nested = ws_rpc(
        &mut ws_inst,
        "r3",
        "network.set_rules",
        json!({ "rules": { "capture_rules": [] } }),
    )
    .await;
    assert_eq!(set_nested["ok"], true, "nested set_rules: {set_nested}");
    assert_eq!(
        set_nested["result"]["rules"]["capture_rules"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let stats = ws_rpc(&mut ws_inst, "s1", "network.stats", json!({})).await;
    assert_eq!(stats["ok"], true, "ws stats: {stats}");
    assert!(stats["result"]["requests_mocked"].as_u64().unwrap() >= 1);
    assert!(stats["result"]["bytes_rx"].as_u64().unwrap() > 0);

    let _ = ws_inst.close(None).await;
    let _ = ws.close(None).await;
    srv.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn wave_a_auth_guards_404_and_destroy_cancels_wait_for_response() {
    let mut srv =
        TestServer::start("wave_a_auth", 4, Some("wave-a-token".to_string()), vec![]).await;
    let base = srv.base_http();
    let tok = Some("wave-a-token");

    let protected_checks = [
        (
            Method::PUT,
            format!("{base}/api/v1/instances/x/network/rules"),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("{base}/api/v1/instances/x/network/rules"),
            None,
        ),
        (
            Method::GET,
            format!("{base}/api/v1/instances/x/network/captured"),
            None,
        ),
        (
            Method::POST,
            format!("{base}/api/v1/instances/x/wait_for_response"),
            Some(json!({ "rule_id": "a" })),
        ),
        (
            Method::POST,
            format!("{base}/api/v1/instances/x/request"),
            Some(json!({ "url": "http://127.0.0.1/" })),
        ),
        (
            Method::GET,
            format!("{base}/api/v1/instances/x/network/stats"),
            None,
        ),
    ];
    for (method, url, body) in protected_checks {
        let (st, err) = http_json(method.clone(), &url, None, body.clone()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {url} should 401");
        assert_eq!(err["error"]["code"], "unauthorized");

        let (st, err) = http_json(method.clone(), &url, tok, body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{method} {url} should 404");
        assert_eq!(err["error"]["code"], "not_found");
    }

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        tok,
        Some(json!({ "instance_id": "cancel-wait", "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let wait_url = format!("{base}/api/v1/instances/cancel-wait/wait_for_response");
    let wait_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &wait_url,
            Some("wave-a-token"),
            Some(json!({ "url_pattern": { "substring": "/never-arrives" }, "timeout_ms": 30000 })),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (st, del) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/cancel-wait"),
        tok,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "destroy failed: {del}");

    let (wait_st, wait_err) = tokio::time::timeout(Duration::from_secs(3), wait_task)
        .await
        .expect("wait_for_response should cancel promptly on destroy")
        .expect("join wait task");
    assert_eq!(
        wait_st,
        StatusCode::CONFLICT,
        "expected 409 cancelled: {wait_err}"
    );
    assert_eq!(wait_err["error"]["code"], "navigation_cancelled");

    srv.stop().await;
}
