//! Bearer authentication, input validation, capacity limit, and graceful shutdown tests.

use crate::fixtures::{TestServer, http_json, http_raw};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[tokio::test]
async fn test_bearer_auth_validation_capacity_and_graceful_shutdown() {
    // Include `+`, `/`, and `=` to verify RFC 3986 percent-decoding on WS `?token=`.
    let token = "secret+bearer/token=2026";
    let encoded_token = "secret%2Bbearer%2Ftoken%3D2026";
    let mut server = TestServer::start("auth_e2e", 1, Some(token.to_string()), Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // 1. `/health` is unauthenticated
    let (status, _) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(status, StatusCode::OK);

    // 2. Protected REST routes require valid Bearer token
    let (status, unauth) =
        http_json(Method::GET, &format!("{base}/api/v1/profiles"), None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(unauth["error"]["code"], "unauthorized");

    let (status, wrong_tok) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles"),
        Some("wrong-token"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong_tok["error"]["code"], "unauthorized");

    let (status, ok_list) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ok_list["total"], 0);

    // 3. WebSocket requires token (Header or `?token=`)
    let ws_err = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect_err("expected 401 on unauthenticated /ws");
    match ws_err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        other => panic!("expected HTTP 401 on /ws, got {other:?}"),
    }

    // Header auth works on /ws
    let mut ws_req = format!("{ws_base}/ws")
        .into_client_request()
        .expect("build ws request");
    ws_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws_hdr, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("connect /ws with Bearer header");
    ws_hdr
        .send(WsMessage::Text(r#"{"id":1,"method":"ping"}"#.into()))
        .await
        .unwrap();
    let frame = ws_hdr.next().await.unwrap().unwrap();
    let parsed: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(parsed["ok"], true);

    // Query fallback `?token=` with percent-encoded `+`, `/`, `=` works on /ws
    let (mut ws_query, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws?token={encoded_token}"))
            .await
            .expect("connect /ws with percent-encoded ?token=");
    ws_query
        .send(WsMessage::Text(r#"{"id":2,"method":"ping"}"#.into()))
        .await
        .unwrap();
    let frame = ws_query.next().await.unwrap().unwrap();
    let parsed: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(parsed["ok"], true);

    // 4. Malformed JSON, proxy credential redaction on errors, path traversal, and unknown route
    let (status, bad_proxy_prof) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        Some(token),
        Some(json!({
            "preset": "chrome_160_macos",
            "proxy": "ftp://alice:SuperSecret@127.0.0.1:21"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_proxy_prof["error"]["code"], "invalid_proxy");
    assert!(
        !bad_proxy_prof.to_string().contains("SuperSecret")
            && !bad_proxy_prof.to_string().contains("alice"),
        "proxy error leaked credentials: {bad_proxy_prof}"
    );

    let (status, bad_proxy_inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({
            "preset": "chrome_160_macos",
            "proxy": "ftp://alice:SuperSecret@127.0.0.1:21"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_proxy_inst["error"]["code"], "invalid_proxy");
    assert!(
        !bad_proxy_inst.to_string().contains("SuperSecret")
            && !bad_proxy_inst.to_string().contains("alice"),
        "instance proxy error leaked credentials: {bad_proxy_inst}"
    );

    let (status, bad_json) = http_raw(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        Some(token),
        Some("application/json"),
        Some(b"{broken json".to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_json["error"]["code"], "invalid_json");

    let (status, traversal) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        Some(token),
        Some(json!({ "id": "../escape", "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(traversal["error"]["code"], "invalid_profile_id");

    let (status, not_found) = http_json(
        Method::GET,
        &format!("{base}/api/v1/does-not-exist"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(not_found["error"]["code"], "not_found");

    // 5. Max instances limit (configured to 1) returns 429 Too Many Requests
    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, cap_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(cap_err["error"]["code"], "capacity_exceeded");

    // 6. Graceful shutdown closes active WebSockets and destroys the active instance cleanly
    let state_ref = server.state.clone();
    assert_eq!(state_ref.instances.active_count().await, 1);
    tokio::time::timeout(std::time::Duration::from_secs(10), server.stop())
        .await
        .expect("graceful shutdown must complete promptly even with open WebSockets");
    assert_eq!(
        state_ref.instances.active_count().await,
        0,
        "graceful shutdown must destroy all remaining active instances"
    );
}

#[cfg(not(feature = "debug"))]
#[tokio::test]
async fn test_debug_routes_disabled_by_default() {
    let mut server = TestServer::start("no_debug_e2e", 2, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    let (status, health) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["debug_enabled"], false);

    for path in [
        "/ui",
        "/ui/",
        "/ui/assets/app.js",
        "/api/v1/instances/nonexistent/diagnostics",
        "/api/v1/instances/nonexistent/preview",
    ] {
        let (status, body) = http_json(Method::GET, &format!("{base}{path}"), None, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "expected 404 when debug feature is off for {path}, got {status}: {body}"
        );
        assert_eq!(body["error"]["code"], "not_found");
    }

    // WebSocket `debug.diagnostics` must also be absent when `debug` feature is off.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect("connect /ws");
    ws.send(WsMessage::Text(
        json!({ "id": "d1", "method": "debug.diagnostics", "params": { "instance_id": "x" } })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    let parsed: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "unknown_method");

    let _ = ws.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn test_chrome_160_primary_and_legacy_chrome_148_presets() {
    let mut server = TestServer::start("preset_compat_e2e", 2, None, Vec::new()).await;
    let base = server.base_http();

    // Primary Chrome 160 desktop & default alias
    for (id, preset) in [
        ("c160-mac", "chrome_160_macos"),
        ("c160-default", "default"),
    ] {
        let (status, body) = http_json(
            Method::POST,
            &format!("{base}/api/v1/profiles"),
            None,
            Some(json!({ "id": id, "preset": preset })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "preset {preset}: {body}");
        assert_eq!(body["fingerprint"]["browser_version"], "160.0.8195.45");
        assert_eq!(body["fingerprint"]["tls_impersonate"], "chrome_160");
        assert!(
            body["fingerprint"]["user_agent"]
                .as_str()
                .unwrap_or("")
                .contains("Chrome/160.0.0.0")
        );
    }

    // Primary Chrome 160 Android & alias
    for (id, preset) in [
        ("c160-pixel", "pixel_9_pro_chrome_160"),
        ("c160-pixel-alias", "pixel_9_pro"),
    ] {
        let (status, body) = http_json(
            Method::POST,
            &format!("{base}/api/v1/profiles"),
            None,
            Some(json!({ "id": id, "preset": preset })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "preset {preset}: {body}");
        assert_eq!(body["fingerprint"]["browser_version"], "160.0.8195.60");
        assert_eq!(body["fingerprint"]["tls_impersonate"], "chrome_160_android");
    }

    // Legacy Chrome 148 presets remain accepted for backwards compatibility
    for (id, preset) in [
        ("c148-mac", "chrome_148_macos"),
        ("c148-pixel", "pixel_9_pro_chrome_148"),
    ] {
        let (status, body) = http_json(
            Method::POST,
            &format!("{base}/api/v1/profiles"),
            None,
            Some(json!({ "id": id, "preset": preset })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "legacy preset {preset}: {body}"
        );
        assert!(
            body["fingerprint"]["browser_version"]
                .as_str()
                .unwrap_or("")
                .starts_with("148.")
        );
        assert!(
            body["fingerprint"]["user_agent"]
                .as_str()
                .unwrap_or("")
                .contains("Chrome/148.0.0.0")
        );
    }

    server.stop().await;
}
