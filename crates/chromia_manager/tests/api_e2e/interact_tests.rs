//! End-to-end tests for the high-level interaction API (`click`, `type`,
//! `scroll`, `wait_for`) across REST (`/instances/{id}/*` and
//! `/instances/{id}/tabs/{tab_id}/*`), WebSocket (`/ws` and
//! `/ws/instances/{id}`), Bearer authentication, and typed error mapping
//! (`404 element_not_found`, `504 wait_timeout`, `400 invalid_*`).

use crate::fixtures::{TestServer, http_json};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

async fn spawn_interact_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind interact server");
    let addr = listener.local_addr().expect("local addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let raw = String::from_utf8_lossy(&buf[..n]);
                let path = raw
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (ct, body) = match path {
                    "/api/ping" => ("application/json", r#"{"ok":true}"#.to_string()),
                    _ => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head>
  <title>Interact E2E</title>
  <style>
    body { margin: 0; height: 2800px; }
    #name, #btn, #dbl, #ctx, #chk { display: block; width: 160px; height: 32px; margin: 8px; }
    #box { width: 220px; height: 100px; overflow: auto; }
    #box-inner { height: 600px; }
  </style>
</head>
<body>
  <form id="f">
    <input id="name" type="text" value="initial" />
    <input id="chk" type="checkbox" />
    <button id="btn" type="button">Submit</button>
  </form>
  <button id="dbl" type="button">Double</button>
  <button id="ctx" type="button">Context</button>
  <div id="box"><div id="box-inner">Tall scrollable inner content</div></div>
  <div id="result"></div>
  <script>
    window.__log = {
      clickTrusted: false,
      dblCount: 0,
      ctxTrusted: false,
      inputTrusted: false,
      enterCount: 0,
      submitCount: 0,
      wheelTrusted: false,
    };
    const inp = document.getElementById('name');
    inp.addEventListener('input', (e) => { if (e.isTrusted) window.__log.inputTrusted = true; });
    inp.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.isTrusted) window.__log.enterCount++; });
    document.getElementById('f').addEventListener('submit', (e) => {
      e.preventDefault();
      window.__log.submitCount++;
    });
    document.getElementById('btn').addEventListener('click', (e) => {
      if (e.isTrusted) window.__log.clickTrusted = true;
      setTimeout(() => {
        const el = document.createElement('div');
        el.id = 'async-done';
        el.textContent = 'hello:' + inp.value;
        document.getElementById('result').appendChild(el);
      }, 45);
    });
    document.getElementById('dbl').addEventListener('dblclick', (e) => {
      if (e.isTrusted) window.__log.dblCount++;
    });
    document.getElementById('ctx').addEventListener('contextmenu', (e) => {
      e.preventDefault();
      if (e.isTrusted) window.__log.ctxTrusted = true;
    });
    window.addEventListener('wheel', (e) => {
      if (e.isTrusted) window.__log.wheelTrusted = true;
    });
  </script>
</body>
</html>"#
                            .to_string(),
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

async fn ws_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    ws.send(WsMessage::Text(
        json!({ "id": id, "method": method, "params": params })
            .to_string()
            .into(),
    ))
    .await
    .expect("ws send");
    match ws.next().await.expect("ws frame").expect("ws ok") {
        WsMessage::Text(txt) => serde_json::from_str(&txt).expect("valid ws json"),
        other => panic!("unexpected ws frame: {other:?}"),
    }
}

#[tokio::test]
async fn test_rest_interactions_auth_and_typed_errors() {
    let (target_addr, target_handle) = spawn_interact_target_server().await;
    let token = "interact-secret-token";
    let mut server =
        TestServer::start("interact_rest_e2e", 4, Some(token.to_string()), Vec::new()).await;
    let base = server.base_http();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    // 1. All 4 interaction routes enforce Bearer auth (401 without token).
    for (suffix, body) in [
        ("click", json!({ "selector": "#btn" })),
        ("type", json!({ "selector": "#name", "text": "a" })),
        ("scroll", json!({ "delta_y": 100.0 })),
        ("wait_for", json!({ "selector": "#btn" })),
    ] {
        let (unauth_status, unauth_body) = http_json(
            Method::POST,
            &format!("{base}/api/v1/instances/{inst_id}/{suffix}"),
            None,
            Some(body),
        )
        .await;
        assert_eq!(
            unauth_status,
            StatusCode::UNAUTHORIZED,
            "route /{suffix} must require Bearer auth: {unauth_body}"
        );
    }

    // 2. Navigate to interactive target page.
    let (status, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        Some(token),
        Some(json!({ "url": format!("http://{target_addr}/") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate: {nav}");

    // 3. `POST /type` with `clear`, `press_enter`, and `humanize: true`.
    let (status, typed) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/type"),
        Some(token),
        Some(json!({
            "selector": "#name",
            "text": "Alice",
            "clear": true,
            "press_enter": true,
            "humanize": true,
            "wpm": 140.0
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "type: {typed}");
    assert_eq!(typed["typed_chars"], 5);
    assert_eq!(typed["value_length"], 5);
    assert_eq!(typed["submitted"], true);

    // 4. `POST /click` (left click with Σ-Λ trajectory, double click, right click, checkbox).
    let (status, clicked) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#btn", "humanize": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "click: {clicked}");
    assert_eq!(clicked["clicked"], true);
    assert_eq!(clicked["tag_name"], "BUTTON");
    assert!(clicked["trajectory_points"].as_u64().unwrap_or(0) >= 2);

    let (status, dbl) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#dbl", "click_count": 2, "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "dblclick: {dbl}");

    let (status, ctx) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#ctx", "button": "right", "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "right click: {ctx}");

    let (status, chk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#chk", "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "checkbox click: {chk}");

    // 5. `POST /wait_for` waits for `#async-done` spawned by clicking `#btn`.
    let (status, waited) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/wait_for"),
        Some(token),
        Some(json!({ "selector": "#async-done", "timeout_ms": 2000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "wait_for: {waited}");
    assert_eq!(waited["matched"], true);

    // 6. `POST /scroll` (window delta_y + to_bottom + to_top + element container).
    let (status, scrolled) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/scroll"),
        Some(token),
        Some(json!({ "delta_y": 500.0, "humanize": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "scroll: {scrolled}");
    assert!(scrolled["scroll_y"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(scrolled["steps"].as_u64().unwrap_or(0) >= 1);

    let (status, top) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/scroll"),
        Some(token),
        Some(json!({ "to_top": true, "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "scroll to_top: {top}");
    assert_eq!(top["scroll_y"], 0.0);

    let (status, el_scroll) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/scroll"),
        Some(token),
        Some(json!({ "selector": "#box", "delta_y": 120.0, "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "element scroll: {el_scroll}");
    assert!(el_scroll["scroll_y"].as_f64().unwrap_or(0.0) >= 100.0);

    // 7. Verify all synthetic events were trusted and DOM state updated cleanly.
    let (status, summary) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        Some(token),
        Some(json!({
            "script": "JSON.stringify({ log: window.__log, done: document.getElementById('async-done').textContent, checked: document.getElementById('chk').checked })"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let parsed: Value = serde_json::from_str(summary["result"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["done"], "hello:Alice");
    assert_eq!(parsed["checked"], true);
    assert_eq!(parsed["log"]["clickTrusted"], true);
    assert_eq!(parsed["log"]["dblCount"], 1);
    assert_eq!(parsed["log"]["ctxTrusted"], true);
    assert_eq!(parsed["log"]["inputTrusted"], true);
    assert_eq!(parsed["log"]["enterCount"], 1);
    assert_eq!(parsed["log"]["submitCount"], 1);
    assert_eq!(parsed["log"]["wheelTrusted"], true);

    // 8. Typed error codes: 404 element_not_found, 504 wait_timeout (page preserved!), 400 validation.
    let (status, not_found) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#missing-el" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not_found: {not_found}");
    assert_eq!(not_found["error"]["code"], "element_not_found");

    let (status, wait_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/wait_for"),
        Some(token),
        Some(json!({ "selector": "#never-appears", "timeout_ms": 200 })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "wait_timeout: {wait_err}"
    );
    assert_eq!(wait_err["error"]["code"], "wait_timeout");

    // Page remains healthy & inspectable after wait_timeout.
    let (status, still_ok) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        Some(token),
        Some(json!({ "script": "document.title" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "after wait_timeout: {still_ok}");
    assert_eq!(still_ok["result"], "Interact E2E");

    let (status, bad_wait) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/wait_for"),
        Some(token),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "bad_wait: {bad_wait}");
    assert_eq!(bad_wait["error"]["code"], "missing_wait_condition");

    server.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn test_tab_scoped_rest_and_ws_interactions() {
    let (target_addr, target_handle) = spawn_interact_target_server().await;
    let mut server = TestServer::start("interact_tab_ws_e2e", 4, None, Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = created["id"].as_str().expect("instance id").to_string();

    // Load tab-1 and create background tab-2.
    let url = format!("http://{target_addr}/");
    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        None,
        Some(json!({ "url": url })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        Some(json!({ "url": url, "activate": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create tab2: {tab2}");
    let tab2_id = tab2["tab_id"].as_str().expect("tab2 id").to_string();

    // 1. Tab-scoped REST interactions on background `tab2`.
    let (status, t_type) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/type"),
        None,
        Some(json!({ "selector": "#name", "text": "TabTwo", "clear": true, "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tab2 type: {t_type}");
    assert_eq!(t_type["typed_chars"], 6);

    let (status, t_click) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/click"),
        None,
        Some(json!({ "selector": "#btn", "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tab2 click: {t_click}");

    let (status, t_wait) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/wait_for"),
        None,
        Some(json!({ "selector": "#async-done", "timeout_ms": 2000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tab2 wait_for: {t_wait}");
    assert_eq!(t_wait["matched"], true);

    let (status, t_scroll) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/scroll"),
        None,
        Some(json!({ "delta_y": 250.0, "humanize": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "tab2 scroll: {t_scroll}");
    assert!(t_scroll["scroll_y"].as_f64().unwrap_or(0.0) > 0.0);

    // 2. WebSocket `/ws` (multiplex) `page.*` on active tab-1 + `tab.*` on tab-2.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect("connect multiplex ws");

    let r1 = ws_rpc(
        &mut ws,
        "w-1",
        "page.type",
        json!({ "instance_id": inst_id, "selector": "#name", "text": "WsTab1", "clear": true, "humanize": false }),
    )
    .await;
    assert_eq!(r1["ok"], true, "ws page.type: {r1}");

    let r2 = ws_rpc(
        &mut ws,
        "w-2",
        "page.click",
        json!({ "instance_id": inst_id, "selector": "#btn", "humanize": false }),
    )
    .await;
    assert_eq!(r2["ok"], true, "ws page.click: {r2}");

    let r3 = ws_rpc(
        &mut ws,
        "w-3",
        "page.wait_for",
        json!({ "instance_id": inst_id, "selector": "#async-done", "timeout_ms": 2000 }),
    )
    .await;
    assert_eq!(r3["ok"], true, "ws page.wait_for: {r3}");

    let r4 = ws_rpc(
        &mut ws,
        "w-4",
        "page.scroll",
        json!({ "instance_id": inst_id, "delta_y": 300.0, "humanize": false }),
    )
    .await;
    assert_eq!(r4["ok"], true, "ws page.scroll: {r4}");
    assert!(r4["result"]["scroll_y"].as_f64().unwrap_or(0.0) > 0.0);

    // Scoped `/ws/instances/{id}` `tab.*` methods + error propagation.
    let (mut ws_scoped, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
            .await
            .expect("connect scoped ws");

    let t1 = ws_rpc(
        &mut ws_scoped,
        "s-1",
        "tab.evaluate",
        json!({ "tab_id": tab2_id, "script": "document.getElementById('async-done').textContent" }),
    )
    .await;
    assert_eq!(t1["ok"], true, "scoped tab2 eval: {t1}");
    assert_eq!(t1["result"]["result"], "hello:TabTwo");

    let t2 = ws_rpc(
        &mut ws_scoped,
        "s-2",
        "tab.click",
        json!({ "tab_id": tab2_id, "selector": "#missing-ws" }),
    )
    .await;
    assert_eq!(t2["ok"], false, "expected element_not_found: {t2}");
    assert_eq!(t2["error"]["code"], "element_not_found");

    let t3 = ws_rpc(
        &mut ws_scoped,
        "s-3",
        "tab.wait_for",
        json!({ "tab_id": tab2_id, "selector": "#never-ws", "timeout_ms": 200 }),
    )
    .await;
    assert_eq!(t3["ok"], false, "expected wait_timeout: {t3}");
    assert_eq!(t3["error"]["code"], "wait_timeout");

    let t4 = ws_rpc(
        &mut ws_scoped,
        "s-4",
        "tab.type",
        json!({ "tab_id": tab2_id, "selector": "#name", "text": "Updated", "clear": true, "humanize": false }),
    )
    .await;
    assert_eq!(t4["ok"], true, "ws tab.type: {t4}");
    assert_eq!(t4["result"]["typed_chars"], 7);

    let t5 = ws_rpc(
        &mut ws_scoped,
        "s-5",
        "tab.scroll",
        json!({ "tab_id": tab2_id, "to_top": true, "humanize": false }),
    )
    .await;
    assert_eq!(t5["ok"], true, "ws tab.scroll: {t5}");
    assert_eq!(t5["result"]["scroll_y"], 0.0);

    let _ = ws.close(None).await;
    let _ = ws_scoped.close(None).await;
    server.stop().await;
    target_handle.abort();
}

async fn spawn_advanced_interact_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind adv server");
    let addr = listener.local_addr().expect("local addr");
    let html = r#"<!doctype html>
<html>
<head>
  <title>Wave I Adv</title>
  <style>
    .drop { width: 120px; height: 32px; }
    .drop .menu { display: none; }
    .drop:hover .menu { display: block; }
  </style>
</head>
<body>
  <div class="drop" id="drop">Menu<div class="menu" id="menu">Revealed</div></div>
  <form id="f"><input id="inp" type="text" value="abc" /></form>
  <select id="single">
    <option value="us">United States</option>
    <option value="jp">Japan</option>
    <option value="de" disabled>Germany</option>
  </select>
  <select id="multi" multiple>
    <option value="r">Red</option>
    <option value="g">Green</option>
    <option value="b">Blue</option>
  </select>
  <script>
    window.__adv = { hover: false, ctrlA: false, submitted: false, changed: 0 };
    document.getElementById('drop').addEventListener('mouseenter', e => {
      if (e.isTrusted) window.__adv.hover = true;
    });
    document.getElementById('inp').addEventListener('keydown', e => {
      if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') window.__adv.ctrlA = true;
    });
    document.getElementById('f').addEventListener('submit', e => {
      e.preventDefault();
      window.__adv.submitted = true;
    });
    document.getElementById('single').addEventListener('change', e => {
      if (e.isTrusted) window.__adv.changed++;
    });
    document.getElementById('multi').addEventListener('change', e => {
      if (e.isTrusted) window.__adv.changed++;
    });
  </script>
</body>
</html>"#;
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                    html.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, handle)
}

#[tokio::test]
async fn test_rest_and_ws_advanced_interactions_hover_press_select() {
    let (target_addr, target_handle) = spawn_advanced_interact_server().await;
    let token = "wave1-secret-token";
    let mut server =
        TestServer::start("wave1_adv_e2e", 4, Some(token.to_string()), Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    let (status, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = created["id"].as_str().unwrap().to_string();
    let base_ref = &base;
    let post = |suffix: String, tok: Option<&'static str>, body: Value| async move {
        http_json(
            Method::POST,
            &format!("{base_ref}/api/v1/instances/{suffix}"),
            tok,
            Some(body),
        )
        .await
    };

    // 1. All 3 new routes enforce Bearer auth (401 without token).
    for (suffix, body) in [
        ("hover", json!({ "selector": "#drop" })),
        ("press", json!({ "key": "Enter" })),
        (
            "select_option",
            json!({ "selector": "#single", "values": ["jp"] }),
        ),
    ] {
        let (st, _) = post(format!("{inst_id}/{suffix}"), None, body).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "route /{suffix} needs auth");
    }

    let url = format!("http://{target_addr}/");
    assert_eq!(
        post(
            format!("{inst_id}/navigate"),
            Some(token),
            json!({ "url": url })
        )
        .await
        .0,
        StatusCode::OK
    );
    let (st, tab2) = post(
        format!("{inst_id}/tabs"),
        Some(token),
        json!({ "url": url, "activate": false }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tab2_id = tab2["tab_id"].as_str().unwrap().to_string();

    // 2. REST instance hover, press (Control+A, literal Space, Enter), select_option (single & multi).
    let (st, hov) = post(
        format!("{inst_id}/hover"),
        Some(token),
        json!({ "selector": "#drop", "humanize": true }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "hover: {hov}");
    assert_eq!(hov["hovered"], true);
    assert!(hov["trajectory_points"].as_u64().unwrap_or(0) >= 2);

    let (st, pr1) = post(
        format!("{inst_id}/press"),
        Some(token),
        json!({ "selector": "#inp", "key": "Control+A", "humanize": false }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "press ctrl+a: {pr1}");

    let (st, sp) = post(
        format!("{inst_id}/press"),
        Some(token),
        json!({ "key": " ", "humanize": false }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "press space: {sp}");
    assert_eq!(sp["key"], " ");
    assert_eq!(sp["code"], "Space");

    let (st, pr2) = post(
        format!("{inst_id}/press"),
        Some(token),
        json!({ "key": "Enter", "humanize": false }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "press enter: {pr2}");
    assert_eq!(pr2["submitted"], true);

    let (st, sel1) = post(
        format!("{inst_id}/select_option"),
        Some(token),
        json!({ "selector": "#single", "labels": ["Japan"] }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "select single: {sel1}");
    assert_eq!(sel1["selected_values"], json!(["jp"]));

    let (st, sel2) = post(
        format!("{inst_id}/select_option"),
        Some(token),
        json!({ "selector": "#multi", "values": ["r", "b"] }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "select multi: {sel2}");
    assert_eq!(sel2["selected_values"], json!(["r", "b"]));

    // Verify CSS :hover dropdown visible + trusted events on tab-1.
    let (st, eval) = post(
        format!("{inst_id}/evaluate"),
        Some(token),
        json!({
            "script": "JSON.stringify({ adv: window.__adv, disp: getComputedStyle(document.getElementById('menu')).display })"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let parsed: Value = serde_json::from_str(eval["result"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["adv"]["hover"], true);
    assert_eq!(parsed["adv"]["ctrlA"], true);
    assert_eq!(parsed["adv"]["submitted"], true);
    assert_eq!(parsed["adv"]["changed"], 2);
    assert_eq!(parsed["disp"], "block");

    // 3. Tab-scoped REST + WebSocket `page.*` & `tab.*` + validation error.
    let (st, bad) = post(
        format!("{inst_id}/select_option"),
        Some(token),
        json!({ "selector": "#single" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad select: {bad}");
    assert_eq!(bad["error"]["code"], "missing_select_criteria");

    let (st, thov) = post(
        format!("{inst_id}/tabs/{tab2_id}/hover"),
        Some(token),
        json!({ "selector": "#drop", "humanize": false }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tab2 hover: {thov}");

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws?token={token}"))
        .await
        .expect("connect ws");
    let w1 = ws_rpc(
        &mut ws,
        "a-1",
        "tab.press",
        json!({ "instance_id": inst_id, "tab_id": tab2_id, "selector": "#inp", "key": "Backspace", "humanize": false }),
    )
    .await;
    assert_eq!(w1["ok"], true, "ws tab.press: {w1}");
    let w2 = ws_rpc(
        &mut ws,
        "a-2",
        "tab.select_option",
        json!({ "instance_id": inst_id, "tab_id": tab2_id, "selector": "#single", "indices": [1] }),
    )
    .await;
    assert_eq!(w2["ok"], true, "ws tab.select_option: {w2}");
    assert_eq!(w2["result"]["selected_values"], json!(["jp"]));
    let w3 = ws_rpc(
        &mut ws,
        "a-3",
        "page.hover",
        json!({ "instance_id": inst_id, "selector": "#drop", "humanize": false }),
    )
    .await;
    assert_eq!(w3["ok"], true, "ws page.hover: {w3}");

    let _ = ws.close(None).await;
    server.stop().await;
    target_handle.abort();
}
