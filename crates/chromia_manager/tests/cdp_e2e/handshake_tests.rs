//! Playwright/Puppeteer handshake, navigation lifecycle ordering, multi-context
//! cookie isolation, HTTP `/json/*` discovery, and WS disconnect teardown tests.

use crate::helpers::{CdpClient, CdpTestServer, http_json, http_req, spawn_fixture_server};
use http::{Method, StatusCode};
use serde_json::{Value, json};

#[tokio::test]
async fn test_playwright_handshake_navigation_lifecycle_and_network_events() {
    let mut server = CdpTestServer::start("handshake", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let base = server.base_http();

    // 1. Playwright calls `GET /json/version/` (trailing slash) and Puppeteer calls `/json/version`
    let (st1, ver1) = http_json(Method::GET, &format!("{base}/json/version/"), None, None).await;
    let (st2, ver2) = http_json(Method::GET, &format!("{base}/json/version"), None, None).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(ver1["Browser"], "Chrome/160.0.0.0");
    assert_eq!(ver1["Protocol-Version"], "1.3");
    assert_eq!(ver1["V8-Version"], "15.8.0");
    assert_eq!(ver1["WebKit-Version"], "537.36");
    let ws_url = ver1["webSocketDebuggerUrl"]
        .as_str()
        .expect("webSocketDebuggerUrl")
        .to_string();
    assert_eq!(ws_url, ver2["webSocketDebuggerUrl"].as_str().unwrap());
    assert!(ws_url.contains("/devtools/browser/"));

    // 2. Connect to browser-level multiplexed WS and run Playwright's init handshake
    let mut cdp = CdpClient::connect(&ws_url, None).await;
    let bver = cdp.call("Browser.getVersion", json!({}), None).await;
    assert_eq!(bver["product"], "Chrome/160.0.0.0");
    assert_eq!(bver["protocolVersion"], "1.3");

    let _ = cdp
        .call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
            None,
        )
        .await;
    let _ = cdp
        .call(
            "Browser.setDownloadBehavior",
            json!({ "behavior": "deny" }),
            None,
        )
        .await;

    let ctx_res = cdp
        .call(
            "Target.createBrowserContext",
            json!({ "disposeOnDetach": true }),
            None,
        )
        .await;
    let ctx_id = ctx_res["browserContextId"]
        .as_str()
        .expect("browserContextId")
        .to_string();

    let target_res = cdp
        .call(
            "Target.createTarget",
            json!({ "url": "about:blank", "browserContextId": ctx_id }),
            None,
        )
        .await;
    let target_id = target_res["targetId"]
        .as_str()
        .expect("targetId")
        .to_string();

    let attached = cdp
        .wait_for_event(|ev| ev["method"] == "Target.attachedToTarget")
        .await;
    let session_id = attached["params"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();
    assert_eq!(attached["params"]["targetInfo"]["targetId"], target_id);
    assert_eq!(attached["params"]["targetInfo"]["browserContextId"], ctx_id);
    assert_eq!(attached["params"]["waitingForDebugger"], true);

    // 3. Session init commands (including safe domain no-ops)
    let _ = cdp.call("Page.enable", json!({}), Some(&session_id)).await;
    let ft = cdp
        .call("Page.getFrameTree", json!({}), Some(&session_id))
        .await;
    assert_eq!(ft["frameTree"]["frame"]["id"], target_id);
    let _ = cdp.call("Log.enable", json!({}), Some(&session_id)).await;
    let _ = cdp
        .call("Audits.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call("WebMCP.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call("Inspector.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call("Performance.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call(
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
            Some(&session_id),
        )
        .await;
    let _ = cdp
        .call("Runtime.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call("Network.enable", json!({}), Some(&session_id))
        .await;
    let _ = cdp
        .call(
            "Runtime.runIfWaitingForDebugger",
            json!({}),
            Some(&session_id),
        )
        .await;

    let win = cdp
        .call("Browser.getWindowForTarget", json!({}), Some(&session_id))
        .await;
    assert_eq!(win["windowId"], 1);
    let _ = cdp
        .call(
            "Browser.setWindowBounds",
            json!({ "windowId": 1, "bounds": { "width": 1440, "height": 900 } }),
            Some(&session_id),
        )
        .await;

    // Drain initial attach events before navigating
    let _ = cdp.take_events();

    // 4. Real Page.navigate + verify exact Chrome lifecycle & network event ordering
    let nav = cdp
        .call(
            "Page.navigate",
            json!({ "url": format!("{fixture_url}/") }),
            Some(&session_id),
        )
        .await;
    assert_eq!(nav["frameId"], target_id);
    let loader_id = nav["loaderId"].as_str().expect("loaderId").to_string();
    assert!(!loader_id.is_empty());

    let events = cdp.take_events();
    let methods: Vec<&str> = events
        .iter()
        .filter(|e| e["sessionId"] == session_id)
        .filter_map(|e| e["method"].as_str())
        .collect();

    let pos = |name: &str| {
        methods
            .iter()
            .position(|m| *m == name)
            .unwrap_or_else(|| panic!("missing event {name} in {methods:?}"))
    };
    assert!(pos("Page.frameStartedNavigating") < pos("Page.frameStartedLoading"));
    assert!(pos("Page.frameStartedLoading") < pos("Runtime.executionContextsCleared"));
    assert!(pos("Runtime.executionContextsCleared") < pos("Page.frameNavigated"));
    assert!(pos("Page.frameNavigated") < pos("Runtime.executionContextCreated"));
    assert!(pos("Runtime.executionContextCreated") < pos("Page.domContentEventFired"));
    assert!(pos("Page.domContentEventFired") < pos("Page.loadEventFired"));
    assert!(pos("Page.loadEventFired") < pos("Page.frameStoppedLoading"));
    assert!(pos("Network.requestWillBeSent") < pos("Network.responseReceived"));
    assert!(pos("Network.responseReceived") < pos("Network.loadingFinished"));

    // Verify Page.lifecycleEvent names include commit, DOMContentLoaded, load, networkAlmostIdle, networkIdle
    let lifecycle_names: Vec<&str> = events
        .iter()
        .filter(|e| e["method"] == "Page.lifecycleEvent" && e["params"]["loaderId"] == loader_id)
        .filter_map(|e| e["params"]["name"].as_str())
        .collect();
    for expected in [
        "commit",
        "DOMContentLoaded",
        "load",
        "networkAlmostIdle",
        "networkIdle",
    ] {
        assert!(
            lifecycle_names.contains(&expected),
            "missing lifecycleEvent '{expected}' in {lifecycle_names:?}"
        );
    }

    // Verify Network.getResponseBody returns the navigated document HTML
    let body_res = cdp
        .call(
            "Network.getResponseBody",
            json!({ "requestId": loader_id }),
            Some(&session_id),
        )
        .await;
    assert!(
        body_res["body"]
            .as_str()
            .unwrap_or("")
            .contains("Hello CDP")
    );
    assert_eq!(body_res["base64Encoded"], false);

    // 5. Verify Storage.getCookies returns Set-Cookie from fixture
    let cookies = cdp
        .call(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    let list = cookies["cookies"].as_array().expect("cookies array");
    let sid = list
        .iter()
        .find(|c| c["name"] == "sid")
        .expect("sid cookie");
    assert_eq!(sid["value"], "abc123");
    assert_eq!(sid["path"], "/");
    assert_eq!(sid["session"], true);

    // Unknown domain returns JSON-RPC -32601 Method not found
    let bad = cdp
        .call_raw("NonExistentDomain.nope", json!({}), Some(&session_id))
        .await;
    assert_eq!(bad["error"]["code"], -32601);

    // Clean teardown via Target.closeTarget + Target.disposeBrowserContext
    let _ = cdp
        .call("Target.closeTarget", json!({ "targetId": target_id }), None)
        .await;
    let _ = cdp
        .call(
            "Target.disposeBrowserContext",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    assert_eq!(server.state.instances.active_count().await, 0);

    cdp.close().await;
    fixture_handle.abort();
    server.stop().await;
}

#[tokio::test]
async fn test_multi_context_cookie_isolation_and_ws_disconnect_cleanup() {
    let mut server = CdpTestServer::start("isolation", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let ws_url = format!("{}/devtools/browser", server.base_ws());

    let mut cdp = CdpClient::connect(&ws_url, None).await;
    let _ = cdp
        .call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            None,
        )
        .await;

    let ctx_a = cdp
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .unwrap()
        .to_string();
    let ctx_b = cdp
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .unwrap()
        .to_string();

    let _ = cdp
        .call(
            "Storage.setCookies",
            json!({
                "browserContextId": ctx_a,
                "cookies": [{ "name": "who", "value": "alice", "url": fixture_url }]
            }),
            None,
        )
        .await;
    let _ = cdp
        .call(
            "Storage.setCookies",
            json!({
                "browserContextId": ctx_b,
                "cookies": [{ "name": "who", "value": "bob", "url": fixture_url }]
            }),
            None,
        )
        .await;

    let ca = cdp
        .call(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_a }),
            None,
        )
        .await;
    let cb = cdp
        .call(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_b }),
            None,
        )
        .await;
    assert_eq!(ca["cookies"][0]["value"], "alice");
    assert_eq!(cb["cookies"][0]["value"], "bob");

    // Clear cookies on ctx_a only
    let _ = cdp
        .call(
            "Storage.clearCookies",
            json!({ "browserContextId": ctx_a }),
            None,
        )
        .await;
    let ca_after = cdp
        .call(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_a }),
            None,
        )
        .await;
    let cb_after = cdp
        .call(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_b }),
            None,
        )
        .await;
    assert_eq!(ca_after["cookies"].as_array().unwrap().len(), 0);
    assert_eq!(cb_after["cookies"][0]["value"], "bob");

    assert_eq!(server.state.instances.active_count().await, 2);

    // Abruptly disconnect WS WITHOUT disposing contexts -> server MUST destroy
    // both ephemeral instances so zero V8 threads/instances leak!
    cdp.close().await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while server.state.instances.active_count().await > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("owned browser contexts must be destroyed on WS disconnect");

    fixture_handle.abort();
    server.stop().await;
}

#[tokio::test]
async fn test_http_json_discovery_and_direct_page_websocket() {
    let mut server = CdpTestServer::start("discovery", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let base = server.base_http();

    // Create a target via PUT /json/new?<url>
    let (st, created) = http_json(
        Method::PUT,
        &format!("{base}/json/new?{fixture_url}/"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let target_id = created["id"].as_str().expect("target id").to_string();
    let page_ws_url = created["webSocketDebuggerUrl"]
        .as_str()
        .expect("page ws url")
        .to_string();
    assert!(page_ws_url.contains(&format!("/devtools/page/{target_id}")));

    // Verify GET /json/list lists the created target
    let (st_list, list) = http_json(Method::GET, &format!("{base}/json/list"), None, None).await;
    assert_eq!(st_list, StatusCode::OK);
    let arr: &Vec<Value> = list.as_array().expect("target list array");
    assert!(arr.iter().any(|t| t["id"] == target_id));

    // Connect directly to /devtools/page/{target_id} (no sessionId needed!)
    let mut page_cdp = CdpClient::connect(&page_ws_url, None).await;
    let eval = page_cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.title", "returnByValue": true }),
            None,
        )
        .await;
    assert_eq!(eval["result"]["value"], "CDP Fixture");
    page_cdp.close().await;

    // Activate & close via HTTP discovery endpoints
    let (st_act, _) = http_req(
        Method::GET,
        &format!("{base}/json/activate/{target_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_act, StatusCode::OK);

    let (st_close, _) = http_req(
        Method::GET,
        &format!("{base}/json/close/{target_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_close, StatusCode::OK);

    fixture_handle.abort();
    server.stop().await;
}
