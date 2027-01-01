//! Regression tests for multi-tenant private-context isolation, FIFO root
//! command pipelining, race-free `Browser.close` reply flushing, viewport
//! override forwarding, and `data:text/html;base64,...` navigation.

use crate::helpers::{CdpClient, CdpTestServer, http_json, http_req, spawn_fixture_server};
use http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn test_private_browser_context_isolated_from_http_and_other_ws_clients() {
    let mut server = CdpTestServer::start("priv_iso", 4, None).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // Client 1 creates a private isolated BrowserContext and target.
    let mut c1 = CdpClient::connect(&format!("{ws_base}/devtools/browser"), None).await;
    let ctx_id = c1
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .expect("browserContextId")
        .to_string();
    let target_id = c1
        .call(
            "Target.createTarget",
            json!({ "url": "about:blank", "browserContextId": ctx_id }),
            None,
        )
        .await["targetId"]
        .as_str()
        .expect("targetId")
        .to_string();

    // 1. HTTP `/json/list` MUST NOT leak Client 1's private target.
    let (st_list, list) = http_json(Method::GET, &format!("{base}/json/list"), None, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert!(
        !list
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == target_id),
        "private target leaked in /json/list: {list}"
    );

    // 2. HTTP `/json/close/{target_id}` & `/json/activate/{target_id}` MUST return 404.
    let (st_act, _) = http_req(
        Method::GET,
        &format!("{base}/json/activate/{target_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_act, StatusCode::NOT_FOUND);
    let (st_close, _) = http_req(
        Method::GET,
        &format!("{base}/json/close/{target_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_close, StatusCode::NOT_FOUND);

    // 3. WS `/devtools/page/{target_id}` & `/cdp/instances/{ctx_id}` MUST reject with 404.
    for path in [
        format!("/devtools/page/{target_id}"),
        format!("/cdp/instances/{ctx_id}"),
    ] {
        let err = tokio_tungstenite::connect_async(format!("{ws_base}{path}"))
            .await
            .expect_err("expected 404 for private context/target");
        match err {
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {path}");
            }
            other => panic!("expected HTTP 404 on {path}, got {other:?}"),
        }
    }

    // 4. Client 2 on `/devtools/browser` cannot inspect, attach, close, or read cookies of Client 1.
    let mut c2 = CdpClient::connect(&format!("{ws_base}/devtools/browser"), None).await;
    let c2_targets = c2.call("Target.getTargets", json!({}), None).await;
    assert!(
        !c2_targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["targetId"] == target_id)
    );
    assert!(
        c2.call_raw(
            "Target.attachToTarget",
            json!({ "targetId": target_id }),
            None
        )
        .await
        .get("error")
        .is_some()
    );
    assert!(
        c2.call_raw("Target.closeTarget", json!({ "targetId": target_id }), None)
            .await
            .get("error")
            .is_some()
    );
    assert!(
        c2.call_raw(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_id }),
            None
        )
        .await
        .get("error")
        .is_some()
    );

    c2.close().await;
    c1.close().await;
    server.stop().await;
}

#[tokio::test]
async fn test_pipelined_root_cookies_and_browser_close_flushes_reply() {
    let mut server = CdpTestServer::start("pipe_close", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let ws_base = server.base_ws();

    let mut cdp = CdpClient::connect(&format!("{ws_base}/devtools/browser"), None).await;
    let ctx_id = cdp
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .unwrap()
        .to_string();

    // Pipeline 5 root Storage commands back-to-back WITHOUT awaiting intermediate replies.
    let id1 = cdp
        .send_only(
            "Storage.clearCookies",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    let id2 = cdp
        .send_only(
            "Storage.setCookies",
            json!({
                "browserContextId": ctx_id,
                "cookies": [{ "name": "order", "value": "first", "url": fixture_url }]
            }),
            None,
        )
        .await;
    let id3 = cdp
        .send_only(
            "Storage.clearCookies",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    let id4 = cdp
        .send_only(
            "Storage.setCookies",
            json!({
                "browserContextId": ctx_id,
                "cookies": [{ "name": "order", "value": "second", "url": fixture_url }]
            }),
            None,
        )
        .await;
    let id5 = cdp
        .send_only(
            "Storage.getCookies",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;

    for id in [id1, id2, id3, id4] {
        let r = cdp.recv_reply(id).await;
        assert!(r.get("error").is_none(), "pipelined id={id} failed: {r}");
    }
    let final_cookies = cdp.recv_reply(id5).await;
    let arr = final_cookies["result"]["cookies"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "order");
    assert_eq!(arr[0]["value"], "second");

    // Browser.close MUST flush its JSON-RPC reply BEFORE closing the socket,
    // and clean up all owned browser contexts on exit.
    let close_id = cdp.send_only("Browser.close", json!({}), None).await;
    let close_reply = cdp.recv_reply(close_id).await;
    assert_eq!(close_reply["result"], json!({}));
    cdp.expect_closed().await;

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while server.state.instances.active_count().await > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("Browser.close must destroy owned contexts");

    fixture_handle.abort();
    server.stop().await;
}

#[tokio::test]
async fn test_data_base64_navigation_and_viewport_override_forwarding() {
    let mut server = CdpTestServer::start("data_vp", 4, None).await;
    let ws_base = server.base_ws();
    let mut cdp = CdpClient::connect(&format!("{ws_base}/devtools/browser"), None).await;

    let _ = cdp
        .call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            None,
        )
        .await;
    let ctx_id = cdp
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .unwrap()
        .to_string();
    let target_id = cdp
        .call(
            "Target.createTarget",
            json!({
                "url": "about:blank",
                "browserContextId": ctx_id,
                "width": 900,
                "height": 600
            }),
            None,
        )
        .await["targetId"]
        .as_str()
        .unwrap()
        .to_string();
    let attached = cdp
        .wait_for_event(|ev| {
            ev["method"] == "Target.attachedToTarget"
                && ev["params"]["targetInfo"]["targetId"] == target_id
        })
        .await;
    let sid = attached["params"]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Target.createTarget(width=900, height=600) forwarded to Layer 1 layout metrics
    let m1 = cdp
        .call("Page.getLayoutMetrics", json!({}), Some(&sid))
        .await;
    assert_eq!(m1["layoutViewport"]["clientWidth"], 900.0);
    assert_eq!(m1["layoutViewport"]["clientHeight"], 600.0);

    // 2. Browser.setWindowBounds(1024, 768) forwarded to Layer 1 layout metrics
    let _ = cdp
        .call(
            "Browser.setWindowBounds",
            json!({ "windowId": 1, "bounds": { "width": 1024, "height": 768 } }),
            Some(&sid),
        )
        .await;
    let m2 = cdp
        .call("Page.getLayoutMetrics", json!({}), Some(&sid))
        .await;
    assert_eq!(m2["layoutViewport"]["clientWidth"], 1024.0);
    assert_eq!(m2["layoutViewport"]["clientHeight"], 768.0);

    // 3. Emulation.clearDeviceMetricsOverride resets cached window bounds to 1280x720
    let _ = cdp
        .call(
            "Emulation.clearDeviceMetricsOverride",
            json!({}),
            Some(&sid),
        )
        .await;
    let win = cdp
        .call("Browser.getWindowForTarget", json!({}), Some(&sid))
        .await;
    assert_eq!(win["bounds"]["width"], 1280);
    assert_eq!(win["bounds"]["height"], 720);

    // 4. Page.navigate to data:text/html;charset=utf-8;base64,... decodes HTML & preserves data: URL
    let _ = cdp.call("Page.enable", json!({}), Some(&sid)).await;
    let _ = cdp.call("Runtime.enable", json!({}), Some(&sid)).await;
    let _ = cdp.take_events();
    let data_url = "data:text/html;charset=utf-8;base64,PGgxIGlkPSJkIj5CYXNlNjQ8L2gxPg==";
    let _ = cdp
        .call("Page.navigate", json!({ "url": data_url }), Some(&sid))
        .await;

    let events = cdp.take_events();
    let nav_ev = events
        .iter()
        .find(|e| e["method"] == "Page.frameNavigated")
        .expect("Page.frameNavigated for data: URL");
    assert_eq!(nav_ev["params"]["frame"]["url"], data_url);

    let eval = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.getElementById('d').textContent", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(eval["result"]["value"], "Base64");

    cdp.close().await;
    server.stop().await;
}

#[tokio::test]
async fn test_pipelined_input_mouse_and_keyboard_burst_preserves_strict_order() {
    let mut server = CdpTestServer::start("pipe_input", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let ws_base = server.base_ws();
    let mut cdp = CdpClient::connect(&format!("{ws_base}/devtools/browser"), None).await;

    let _ = cdp
        .call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            None,
        )
        .await;
    let ctx_id = cdp
        .call("Target.createBrowserContext", json!({}), None)
        .await["browserContextId"]
        .as_str()
        .unwrap()
        .to_string();
    let target_id = cdp
        .call(
            "Target.createTarget",
            json!({ "url": "about:blank", "browserContextId": ctx_id }),
            None,
        )
        .await["targetId"]
        .as_str()
        .unwrap()
        .to_string();
    let attached = cdp
        .wait_for_event(|ev| {
            ev["method"] == "Target.attachedToTarget"
                && ev["params"]["targetInfo"]["targetId"] == target_id
        })
        .await;
    let sid = attached["params"]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();

    let _ = cdp.call("Page.enable", json!({}), Some(&sid)).await;
    let _ = cdp
        .call(
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
            Some(&sid),
        )
        .await;
    let _ = cdp.call("Runtime.enable", json!({}), Some(&sid)).await;
    let _ = cdp
        .call(
            "Page.navigate",
            json!({ "url": format!("{fixture_url}/") }),
            Some(&sid),
        )
        .await;

    // Record every mouse event in arrival order inside the page.
    let _ = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "window.__evLog = []; for (const t of ['mousedown','mouseup','click']) document.addEventListener(t, e => window.__evLog.push(t + ':' + (e.target.id || e.target.tagName)), true);"
            }),
            Some(&sid),
        )
        .await;

    // Resolve button & link centers via DOM.getContentQuads.
    let doc_id = cdp
        .call("DOM.getDocument", json!({ "depth": 2 }), Some(&sid))
        .await["root"]["nodeId"]
        .as_i64()
        .unwrap();
    let inp_id = cdp
        .call(
            "DOM.querySelector",
            json!({ "nodeId": doc_id, "selector": "#inp" }),
            Some(&sid),
        )
        .await["nodeId"]
        .as_i64()
        .unwrap();
    let btn_id = cdp
        .call(
            "DOM.querySelector",
            json!({ "nodeId": doc_id, "selector": "#btn" }),
            Some(&sid),
        )
        .await["nodeId"]
        .as_i64()
        .unwrap();
    let lnk_id = cdp
        .call(
            "DOM.querySelector",
            json!({ "nodeId": doc_id, "selector": "#lnk" }),
            Some(&sid),
        )
        .await["nodeId"]
        .as_i64()
        .unwrap();

    let center = |quads: &serde_json::Value| {
        let q = quads["quads"][0].as_array().expect("quad");
        let cx = (q[0].as_f64().unwrap() + q[4].as_f64().unwrap()) / 2.0;
        let cy = (q[1].as_f64().unwrap() + q[5].as_f64().unwrap()) / 2.0;
        (cx, cy)
    };
    let (btn_x, btn_y) = center(
        &cdp.call(
            "DOM.getContentQuads",
            json!({ "nodeId": btn_id }),
            Some(&sid),
        )
        .await,
    );
    let (lnk_x, lnk_y) = center(
        &cdp.call(
            "DOM.getContentQuads",
            json!({ "nodeId": lnk_id }),
            Some(&sid),
        )
        .await,
    );

    // Pipeline DOM.focus + Input.insertText + mouseMoved/Pressed/Released on #btn in ONE burst.
    let ids = [
        cdp.send_only("DOM.focus", json!({ "nodeId": inp_id }), Some(&sid))
            .await,
        cdp.send_only("Input.insertText", json!({ "text": "Burst" }), Some(&sid))
            .await,
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": btn_x, "y": btn_y }),
            Some(&sid),
        )
        .await,
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": btn_x, "y": btn_y, "button": "left", "buttons": 1, "clickCount": 1 }),
            Some(&sid),
        )
        .await,
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": btn_x, "y": btn_y, "button": "left", "buttons": 0, "clickCount": 1 }),
            Some(&sid),
        )
        .await,
    ];
    for id in ids {
        let r = cdp.recv_reply(id).await;
        assert!(
            r.get("error").is_none(),
            "pipelined input id={id} failed: {r}"
        );
    }

    let check = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "({ out: document.getElementById('out').textContent, log: window.__evLog })",
                "returnByValue": true
            }),
            Some(&sid),
        )
        .await;
    assert_eq!(check["result"]["value"]["out"], "clicked:Burst");
    assert_eq!(
        check["result"]["value"]["log"],
        json!(["mousedown:btn", "mouseup:btn", "click:btn"])
    );

    // Now pipeline a second consecutive click burst on <a id="lnk" href="/next"> and verify navigation!
    let _ = cdp.take_events();
    let nav_ids = [
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": lnk_x, "y": lnk_y }),
            Some(&sid),
        )
        .await,
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": lnk_x, "y": lnk_y, "button": "left", "buttons": 1, "clickCount": 1 }),
            Some(&sid),
        )
        .await,
        cdp.send_only(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": lnk_x, "y": lnk_y, "button": "left", "buttons": 0, "clickCount": 1 }),
            Some(&sid),
        )
        .await,
    ];
    for id in nav_ids {
        let r = cdp.recv_reply(id).await;
        assert!(
            r.get("error").is_none(),
            "pipelined link click id={id} failed: {r}"
        );
    }

    let nav_ev = cdp
        .wait_for_event(|ev| {
            ev["method"] == "Page.frameNavigated"
                && ev["params"]["frame"]["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/next"))
        })
        .await;
    assert!(
        nav_ev["params"]["frame"]["url"]
            .as_str()
            .unwrap()
            .ends_with("/next")
    );

    cdp.close().await;
    fixture_handle.abort();
    server.stop().await;
}
