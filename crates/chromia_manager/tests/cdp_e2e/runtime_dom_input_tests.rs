//! End-to-end tests for Runtime (evaluate/RemoteObject/callFunctionOn/bindings),
//! Page (isolated worlds/init scripts/setDocumentContent/screenshot/metrics),
//! DOM (describeNode/getContentQuads/getBoxModel), Accessibility, and Input.

use crate::helpers::{CdpClient, CdpTestServer, spawn_fixture_server};
use serde_json::json;

async fn open_fixture_session(cdp: &mut CdpClient, fixture_url: &str) -> (String, String, String) {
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
        .call("Page.navigate", json!({ "url": fixture_url }), Some(&sid))
        .await;
    let _ = cdp.take_events();
    (ctx_id, target_id, sid)
}

#[tokio::test]
async fn test_runtime_isolated_world_bindings_and_init_scripts() {
    let mut server = CdpTestServer::start("runtime", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let mut cdp = CdpClient::connect(&format!("{}/devtools/browser", server.base_ws()), None).await;
    let (ctx_id, target_id, sid) = open_fixture_session(&mut cdp, &format!("{fixture_url}/")).await;

    // 1. Runtime.evaluate primitives, unserializableValue, Promise, and exceptionDetails
    let num = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "21 * 2", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(num["result"]["type"], "number");
    assert_eq!(num["result"]["value"], 42);

    let nan = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "NaN", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(nan["result"]["unserializableValue"], "NaN");

    let prom = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "Promise.resolve({ ok: true, n: 7 })",
                "awaitPromise": true,
                "returnByValue": true
            }),
            Some(&sid),
        )
        .await;
    assert_eq!(prom["result"]["value"], json!({ "ok": true, "n": 7 }));

    let thrown = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "(() => { throw new Error('cdp-boom'); })()" }),
            Some(&sid),
        )
        .await;
    assert!(thrown.get("exceptionDetails").is_some());

    // 2. RemoteObject handle -> Runtime.callFunctionOn -> Runtime.getProperties -> releaseObject
    let handle = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "({ x: 10, y: 20 })", "returnByValue": false }),
            Some(&sid),
        )
        .await;
    let obj_id = handle["result"]["objectId"]
        .as_str()
        .expect("objectId")
        .to_string();

    let called = cdp
        .call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": obj_id,
                "functionDeclaration": "function(add) { return this.x + this.y + add; }",
                "arguments": [{ "value": 12 }],
                "returnByValue": true
            }),
            Some(&sid),
        )
        .await;
    assert_eq!(called["result"]["value"], 42);

    let props = cdp
        .call(
            "Runtime.getProperties",
            json!({ "objectId": obj_id, "ownProperties": true }),
            Some(&sid),
        )
        .await;
    assert!(
        props["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "x" && p["value"]["value"] == 10)
    );
    let _ = cdp
        .call(
            "Runtime.releaseObject",
            json!({ "objectId": obj_id }),
            Some(&sid),
        )
        .await;

    // 3. Page.createIsolatedWorld isolation check (ZERO leak to main window!)
    let iso = cdp
        .call(
            "Page.createIsolatedWorld",
            json!({
                "frameId": target_id,
                "worldName": "__playwright_utility_world__",
                "grantUniveralAccess": true
            }),
            Some(&sid),
        )
        .await;
    let iso_ctx = iso["executionContextId"]
        .as_i64()
        .expect("isolated executionContextId");
    let _ = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "contextId": iso_ctx,
                "expression": "globalThis.__isoSecret = 99; document.getElementById('title').textContent",
                "returnByValue": true
            }),
            Some(&sid),
        )
        .await;
    let main_check = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "typeof window.__isoSecret", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(main_check["result"]["value"], "undefined");

    // 4. Runtime.addBinding -> Runtime.bindingCalled pushed asynchronously
    let _ = cdp
        .call(
            "Runtime.addBinding",
            json!({ "name": "__test_binding__" }),
            Some(&sid),
        )
        .await;
    let _ = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "window.__test_binding__('hello-from-v8')" }),
            Some(&sid),
        )
        .await;
    let binding_ev = cdp
        .wait_for_event(|ev| ev["method"] == "Runtime.bindingCalled")
        .await;
    assert_eq!(binding_ev["sessionId"], sid);
    assert_eq!(binding_ev["params"]["name"], "__test_binding__");
    assert_eq!(binding_ev["params"]["payload"], "hello-from-v8");

    // 5. Page.addScriptToEvaluateOnNewDocument runs on next navigation
    let _ = cdp
        .call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": "window.__initRan = 'ok-init';" }),
            Some(&sid),
        )
        .await;
    let _ = cdp
        .call(
            "Page.navigate",
            json!({ "url": format!("{fixture_url}/next") }),
            Some(&sid),
        )
        .await;
    let init_val = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "window.__initRan", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(init_val["result"]["value"], "ok-init");

    let _ = cdp
        .call(
            "Target.disposeBrowserContext",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    cdp.close().await;
    fixture_handle.abort();
    server.stop().await;
}

#[tokio::test]
async fn test_dom_geometry_input_click_type_and_set_document_content() {
    let mut server = CdpTestServer::start("dom_input", 4, None).await;
    let (fixture_url, fixture_handle) = spawn_fixture_server().await;
    let mut cdp = CdpClient::connect(&format!("{}/devtools/browser", server.base_ws()), None).await;
    let (ctx_id, target_id, sid) = open_fixture_session(&mut cdp, &format!("{fixture_url}/")).await;

    // 1. DOM.getDocument -> querySelector -> describeNode -> getContentQuads -> getBoxModel
    let doc = cdp
        .call("DOM.getDocument", json!({ "depth": 2 }), Some(&sid))
        .await;
    let root_id = doc["root"]["nodeId"].as_u64().expect("root nodeId");
    assert!(root_id >= 1);
    assert_eq!(doc["root"]["frameId"], target_id);

    let inp_node_id = cdp
        .call(
            "DOM.querySelector",
            json!({ "nodeId": root_id, "selector": "#inp" }),
            Some(&sid),
        )
        .await["nodeId"]
        .as_u64()
        .expect("inp nodeId");
    assert!(inp_node_id >= 1);

    let btn_node_id = cdp
        .call(
            "DOM.querySelector",
            json!({ "nodeId": root_id, "selector": "#btn" }),
            Some(&sid),
        )
        .await["nodeId"]
        .as_u64()
        .expect("btn nodeId");

    let desc = cdp
        .call(
            "DOM.describeNode",
            json!({ "nodeId": btn_node_id }),
            Some(&sid),
        )
        .await;
    assert_eq!(desc["node"]["localName"], "button");

    let quads = cdp
        .call(
            "DOM.getContentQuads",
            json!({ "nodeId": btn_node_id }),
            Some(&sid),
        )
        .await;
    let first_quad = quads["quads"][0].as_array().expect("button quad");
    assert_eq!(first_quad.len(), 8);
    let btn_cx = (first_quad[0].as_f64().unwrap() + first_quad[4].as_f64().unwrap()) / 2.0;
    let btn_cy = (first_quad[1].as_f64().unwrap() + first_quad[5].as_f64().unwrap()) / 2.0;

    let box_model = cdp
        .call(
            "DOM.getBoxModel",
            json!({ "nodeId": btn_node_id }),
            Some(&sid),
        )
        .await;
    assert!(box_model["model"]["width"].as_i64().unwrap_or(0) > 0);
    assert!(box_model["model"]["height"].as_i64().unwrap_or(0) > 0);

    // 2. Focus #inp + Input.insertText + Input.dispatchMouseEvent click on #btn
    let _ = cdp
        .call("DOM.focus", json!({ "nodeId": inp_node_id }), Some(&sid))
        .await;
    let _ = cdp
        .call("Input.insertText", json!({ "text": "Chromia" }), Some(&sid))
        .await;
    let _ = cdp
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": btn_cx, "y": btn_cy }),
            Some(&sid),
        )
        .await;
    let _ = cdp
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": btn_cx, "y": btn_cy, "button": "left", "buttons": 1, "clickCount": 1 }),
            Some(&sid),
        )
        .await;
    let _ = cdp
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": btn_cx, "y": btn_cy, "button": "left", "buttons": 0, "clickCount": 1 }),
            Some(&sid),
        )
        .await;

    let out = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.getElementById('out').textContent", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(out["result"]["value"], "clicked:Chromia");

    // 3. Layout metrics, AXTree, screenshot, and Page.setDocumentContent
    let metrics = cdp
        .call("Page.getLayoutMetrics", json!({}), Some(&sid))
        .await;
    assert!(
        metrics["layoutViewport"]["clientWidth"]
            .as_f64()
            .unwrap_or(0.0)
            > 0.0
    );

    let ax = cdp
        .call("Accessibility.getFullAXTree", json!({}), Some(&sid))
        .await;
    assert!(!ax["nodes"].as_array().unwrap().is_empty());

    let shot = cdp
        .call(
            "Page.captureScreenshot",
            json!({ "format": "png" }),
            Some(&sid),
        )
        .await;
    assert!(!shot["data"].as_str().unwrap_or("").is_empty());

    let _ = cdp
        .call(
            "Page.setDocumentContent",
            json!({ "html": "<html><body><p id=\"inline\">Updated</p></body></html>" }),
            Some(&sid),
        )
        .await;
    let inline_txt = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.getElementById('inline').textContent", "returnByValue": true }),
            Some(&sid),
        )
        .await;
    assert_eq!(inline_txt["result"]["value"], "Updated");

    let _ = cdp
        .call(
            "Target.disposeBrowserContext",
            json!({ "browserContextId": ctx_id }),
            None,
        )
        .await;
    cdp.close().await;
    fixture_handle.abort();
    server.stop().await;
}
