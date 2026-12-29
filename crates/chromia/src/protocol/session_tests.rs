use super::*;

#[tokio::test]
async fn handle_page_enable() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 1,
        method: "Page.enable".to_string(),
        params: serde_json::Value::Null,
    };
    let (resp, _events) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("\"id\":1"));
    assert!(session.is_domain_enabled("Page"));
}

#[tokio::test]
async fn handle_runtime_evaluate() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 2,
        method: "Runtime.evaluate".to_string(),
        params: serde_json::json!({"expression": "1 + 2"}),
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("3"), "response: {}", resp);
}

#[tokio::test]
async fn handle_runtime_evaluate_await_promise() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 20,
        method: "Runtime.evaluate".to_string(),
        params: serde_json::json!({
            "expression": "new Promise(r => setTimeout(() => r('cdp-awaited'), 25))",
            "awaitPromise": true,
            "returnByValue": true,
        }),
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("cdp-awaited"), "response: {}", resp);

    let rej_req = CdpRequest {
        id: 21,
        method: "Runtime.evaluate".to_string(),
        params: serde_json::json!({
            "expression": "Promise.reject(new Error('cdp-rej'))",
            "awaitPromise": true,
        }),
    };
    let (rej_resp, _) = session.handle_request(&mut page, &rej_req, None).await;
    assert!(
        rej_resp.contains("exceptionDetails") && rej_resp.contains("cdp-rej"),
        "response: {}",
        rej_resp
    );

    // Explicit `timeout` with `awaitPromise: false` must bound synchronous scripts.
    let sync_to_req = CdpRequest {
        id: 22,
        method: "Runtime.evaluate".to_string(),
        params: serde_json::json!({
            "expression": "while (true) {}",
            "awaitPromise": false,
            "timeout": 100,
        }),
    };
    let (sync_to_resp, _) = session.handle_request(&mut page, &sync_to_req, None).await;
    assert!(
        sync_to_resp.contains("exceptionDetails") && sync_to_resp.contains("evaluate timed out"),
        "expected sync timeout exceptionDetails, got: {}",
        sync_to_resp
    );

    // Isolate remains usable right after sync CDP timeout.
    let recover_req = CdpRequest {
        id: 23,
        method: "Runtime.evaluate".to_string(),
        params: serde_json::json!({"expression": "6 * 7"}),
    };
    let (recover_resp, _) = session.handle_request(&mut page, &recover_req, None).await;
    assert!(recover_resp.contains("42"), "response: {}", recover_resp);
}

#[tokio::test]
async fn handle_runtime_enable_emits_context() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 3,
        method: "Runtime.enable".to_string(),
        params: serde_json::Value::Null,
    };
    let (_, events) = session.handle_request(&mut page, &req, None).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].method, "Runtime.executionContextCreated");
}

#[tokio::test]
async fn handle_page_navigate() {
    let mut session = CdpSession::new();
    session.enable_domain("Page");
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 4,
        method: "Page.navigate".to_string(),
        params: serde_json::json!({"url": "about:blank"}),
    };
    let (resp, events) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("frameId"));
    assert!(resp.contains("loaderId"));
    // Should emit frameNavigated + domContentEventFired + loadEventFired
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].method, "Page.frameNavigated");
    assert_eq!(events[1].method, "Page.domContentEventFired");
    assert_eq!(events[2].method, "Page.loadEventFired");
}

#[tokio::test]
async fn handle_dom_get_document() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 5,
        method: "DOM.getDocument".to_string(),
        params: serde_json::json!({}),
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("\"nodeType\":9"));
    assert!(resp.contains("#document"));
}

#[tokio::test]
async fn handle_dom_query_selector() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html(
        "<html><head></head><body><div id='test'></div></body></html>",
        None,
    )
    .await
    .unwrap();
    let req = CdpRequest {
        id: 6,
        method: "DOM.querySelector".to_string(),
        params: serde_json::json!({"nodeId": 1, "selector": "#test"}),
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("\"nodeId\":2"), "response: {}", resp);
}

#[tokio::test]
async fn handle_unknown_method() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 99,
        method: "Unknown.method".to_string(),
        params: serde_json::Value::Null,
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("-32601"), "response: {}", resp);
    assert!(resp.contains("Unknown.method"));
}

#[tokio::test]
async fn handle_browser_get_version() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 7,
        method: "Browser.getVersion".to_string(),
        params: serde_json::Value::Null,
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("chromia"));
}

#[tokio::test]
async fn handle_add_script_on_new_document() {
    let mut session = CdpSession::new();
    let mut page = Page::from_html("<html><head></head><body></body></html>", None)
        .await
        .unwrap();
    let req = CdpRequest {
        id: 8,
        method: "Page.addScriptToEvaluateOnNewDocument".to_string(),
        params: serde_json::json!({"source": "window.__test = true;"}),
    };
    let (resp, _) = session.handle_request(&mut page, &req, None).await;
    assert!(resp.contains("identifier"));
    assert_eq!(session.scripts_on_new_document.len(), 1);
}
