//! Browserbase-style per-instance `/cdp/instances/{id}` attachment and
//! Bearer + `?token=` authentication enforcement tests across CDP endpoints.

use crate::helpers::{CdpClient, CdpTestServer, http_json, spawn_fixture_server};
use http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn test_per_instance_cdp_shares_state_and_persists_after_ws_disconnect() {
    let mut server = CdpTestServer::start("instance_cdp", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // 1. Create an instance via REST API and navigate to seed a cookie
    let (st, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "direct": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    let (st_nav, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({ "url": format!("{fixture_url}/cookies?set=rest_cookie=from_rest") })),
    )
    .await;
    assert_eq!(st_nav, StatusCode::OK);

    // 2. Attach directly via /cdp/instances/{id}
    let mut cdp = CdpClient::connect(&format!("{ws_base}/cdp/instances/{inst_id}"), None).await;
    let _ = cdp
        .call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            None,
        )
        .await;
    let attached = cdp
        .wait_for_event(|ev| ev["method"] == "Target.attachedToTarget")
        .await;
    let sid = attached["params"]["sessionId"]
        .as_str()
        .expect("attached sessionId")
        .to_string();
    assert_eq!(
        attached["params"]["targetInfo"]["browserContextId"],
        inst_id
    );

    // 3. Default context Storage.getCookies (no browserContextId) reads the bound instance
    let cookies = cdp.call("Storage.getCookies", json!({}), None).await;
    let arr = cookies["cookies"].as_array().expect("cookies array");
    assert!(
        arr.iter()
            .any(|c| c["name"] == "rest_cookie" && c["value"] == "from_rest"),
        "expected rest_cookie in {arr:?}"
    );

    // 4. Write a cookie via CDP and verify navigation sends both cookies
    let _ = cdp
        .call(
            "Storage.setCookies",
            json!({
                "cookies": [{ "name": "cdp_cookie", "value": "from_cdp", "url": fixture_url }]
            }),
            None,
        )
        .await;
    let _ = cdp.call("Page.enable", json!({}), Some(&sid)).await;
    let _ = cdp
        .call(
            "Page.navigate",
            json!({ "url": format!("{fixture_url}/cookies") }),
            Some(&sid),
        )
        .await;
    let echoed = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.getElementById('cookie-echo').textContent", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    let echo_str = echoed["result"]["value"].as_str().unwrap_or("");
    assert!(echo_str.contains("rest_cookie=from_rest"));
    assert!(echo_str.contains("cdp_cookie=from_cdp"));

    // 5. Disconnect CDP WS -> instance MUST remain alive and REST state reflects CDP cookie
    cdp.close().await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(server.state.instances.active_count().await, 1);

    let (st_state, state_json) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/state"),
        None,
        None,
    )
    .await;
    assert_eq!(st_state, StatusCode::OK);
    let state_cookies = state_json["cookies"].as_array().expect("state cookies");
    assert!(
        state_cookies
            .iter()
            .any(|c| c["name"] == "cdp_cookie" && c["value"] == "from_cdp"),
        "expected cdp_cookie reflected in REST state: {state_cookies:?}"
    );

    // Unknown instance ID on /cdp/instances/{id} rejects with 404 before WS upgrade
    let err = tokio_tungstenite::connect_async(format!("{ws_base}/cdp/instances/no-such-id"))
        .await
        .expect_err("expected 404 for unknown instance");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
        other => panic!("expected HTTP 404, got {other:?}"),
    }

    fixture_handle.abort();
    server.stop().await;
}

#[tokio::test]
async fn test_cdp_endpoints_enforce_bearer_and_query_token_auth() {
    let token = "cdp+secret/token=2026";
    let encoded = "cdp%2Bsecret%2Ftoken%3D2026";
    let mut server = CdpTestServer::start("cdp_auth", 2, Some(token.to_string())).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // 1. Missing or wrong token rejected with 401 on /json/version and /json/list
    for path in ["/json/version", "/json/version/", "/json/list"] {
        let (st_no, _) = http_json(Method::GET, &format!("{base}{path}"), None, None).await;
        assert_eq!(st_no, StatusCode::UNAUTHORIZED);
        let (st_bad, _) = http_json(
            Method::GET,
            &format!("{base}{path}"),
            Some("wrong-token"),
            None,
        )
        .await;
        assert_eq!(st_bad, StatusCode::UNAUTHORIZED);
    }

    // 2. Unauthenticated WS upgrades on /devtools/browser and /cdp/instances/x rejected with 401
    for ws_path in ["/devtools/browser", "/cdp/instances/any-id"] {
        let err = tokio_tungstenite::connect_async(format!("{ws_base}{ws_path}"))
            .await
            .expect_err("expected 401 without token");
        match err {
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
            }
            other => panic!("expected HTTP 401 on {ws_path}, got {other:?}"),
        }
    }

    // 3. REST /api/v1/* MUST still reject ?token= query auth (Bearer header only)
    let (st_rest_q, _) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles?token={encoded}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_rest_q, StatusCode::UNAUTHORIZED);

    // 4. Bearer header succeeds on /json/version WITHOUT embedding token in WS URL
    let (st_bearer, ver_bearer) = http_json(
        Method::GET,
        &format!("{base}/json/version"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(st_bearer, StatusCode::OK);
    let bearer_ws_url = ver_bearer["webSocketDebuggerUrl"].as_str().unwrap();
    assert!(!bearer_ws_url.contains("token="));

    let mut cdp_hdr = CdpClient::connect(bearer_ws_url, Some(token)).await;
    let bver = cdp_hdr.call("Browser.getVersion", json!({}), None).await;
    assert_eq!(bver["product"], "Chrome/160.0.0.0");
    cdp_hdr.close().await;

    // 5. Query ?token= succeeds on /json/version/ AND preserves ?token= on webSocketDebuggerUrl
    let (st_query, ver_query) = http_json(
        Method::GET,
        &format!("{base}/json/version/?token={encoded}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_query, StatusCode::OK);
    let query_ws_url = ver_query["webSocketDebuggerUrl"].as_str().unwrap();
    assert!(
        query_ws_url.ends_with(&format!("?token={encoded}")),
        "expected preserved ?token= suffix on {query_ws_url}"
    );

    let mut cdp_q = CdpClient::connect(query_ws_url, None).await;
    let bver_q = cdp_q.call("Browser.getVersion", json!({}), None).await;
    assert_eq!(bver_q["product"], "Chrome/160.0.0.0");
    cdp_q.close().await;

    server.stop().await;
}
