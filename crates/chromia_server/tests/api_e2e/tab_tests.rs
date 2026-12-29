//! End-to-end multi-tab `BrowserContext` tests for `chromia_server`:
//! - REST `/api/v1/instances/{id}/tabs` lifecycle, `max_tabs` 429 guard, 404 errors,
//!   shared cookies + live `localStorage` / `StorageEvent` synchronization, and unified state export.
//! - WebSocket `tab.*` JSON RPC protocol on both `/ws` and `/ws/instances/{id}`.
//! - Debug feature (`#[cfg(feature = "debug")]`) tab-scoped `/diagnostics`, `/preview`,
//!   and WebSocket `debug.diagnostics` / `tab.diagnostics`.

use crate::fixtures::{TestServer, http_json};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Spawns a local HTTP/1.1 mock target serving distinct multi-tab HTML pages.
async fn spawn_multi_tab_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind multi-tab target");
    let addr = listener.local_addr().expect("multi-tab target local_addr");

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
                let mut lines = raw.lines();
                let path = lines
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let mut headers = HashMap::<String, String>::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let cookie_hdr = headers.get("cookie").cloned().unwrap_or_default();

                let (extra_headers, body) = match path {
                    "/tab-alpha" => (
                        "Set-Cookie: ctx_tok=shared42; Path=/\r\n",
                        r#"<!doctype html>
<html>
<head><title>Tab Alpha</title></head>
<body>
  <h1 id="panel">Alpha Panel</h1>
  <script>
    window.storageEvents = [];
    window.addEventListener('storage', (ev) => {
      window.storageEvents.push(ev.key + ':' + ev.oldValue + '->' + ev.newValue);
    });
    localStorage.setItem('shared_key', 'from_alpha');
    console.log('alpha-boot-log');
  </script>
</body>
</html>"#
                            .to_string(),
                    ),
                    "/tab-beta" => (
                        "",
                        format!(
                            r#"<!doctype html>
<html>
<head><title>Tab Beta</title></head>
<body>
  <h1 id="panel">Beta Panel</h1>
  <div id="echo-cookie">{cookie_hdr}</div>
  <script>
    console.warn('beta-boot-log');
  </script>
</body>
</html>"#
                        ),
                    ),
                    "/tab-gamma" => (
                        "",
                        r#"<!doctype html>
<html>
<head><title>Tab Gamma</title></head>
<body>
  <h1 id="panel">Gamma Panel</h1>
  <div id="box" style="width: 240px; height: 80px;">Gamma Box</div>
  <script>
    console.info('gamma-boot-log');
  </script>
</body>
</html>"#
                            .to_string(),
                    ),
                    "/opener" => (
                        "",
                        r#"<!doctype html><html><head><title>Opener Tab</title></head><body><script>
window.bcLog = [];
window.msgLog = [];
window.bc = new BroadcastChannel('srv-sync');
window.bc.onmessage = (e) => window.bcLog.push(e.data);
window.addEventListener('message', (e) => {
  window.msgLog.push(e.data + '@' + (e.source === window.childWin));
  if (e.data === 'popup-ready') e.source.postMessage('opener-ack', '*');
});
</script></body></html>"#
                            .to_string(),
                    ),
                    "/popup" => (
                        "",
                        r#"<!doctype html><html><head><title>Popup Tab</title></head><body><script>
window.popMsgs = [];
window.addEventListener('message', (e) => window.popMsgs.push(e.data));
if (window.opener) window.opener.postMessage('popup-ready', '*');
</script></body></html>"#
                            .to_string(),
                    ),
                    _ => (
                        "",
                        r#"<!doctype html><html><head><title>Fallback</title></head><body><h1 id="panel">Fallback</h1></body></html>"#
                            .to_string(),
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

async fn ws_rpc<S>(ws: &mut S, id: &str, method: &str, params: Value) -> Value
where
    S: SinkExt<WsMessage>
        + StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
    S::Error: std::fmt::Debug,
{
    ws.send(WsMessage::Text(
        json!({ "id": id, "method": method, "params": params })
            .to_string()
            .into(),
    ))
    .await
    .expect("send ws rpc");

    let frame = ws
        .next()
        .await
        .expect("ws stream open")
        .expect("ws frame ok");
    match frame {
        WsMessage::Text(txt) => serde_json::from_str(&txt).expect("valid ws json"),
        other => panic!("expected text frame, got {other:?}"),
    }
}

async fn post_ok(url: &str, body: Value) -> Value {
    let (status, resp) = http_json(Method::POST, url, None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "POST {url}: {resp}");
    resp
}

async fn get_ok(url: &str) -> Value {
    let (status, resp) = http_json(Method::GET, url, None, None).await;
    assert_eq!(status, StatusCode::OK, "GET {url}: {resp}");
    resp
}

#[tokio::test]
async fn test_rest_multi_tab_lifecycle_and_shared_context() {
    let (target_addr, target_handle) = spawn_multi_tab_target_server().await;
    let mut server = TestServer::start("tabs_rest", 4, None, Vec::new()).await;
    let base = server.base_http();

    // 1. Launch instance with `max_tabs: 3` -> initial `tab-1` active
    let (status, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "preset": "chrome_160_macos", "max_tabs": 3 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {inst}");
    let inst_id = inst["id"].as_str().expect("instance id").to_string();
    let inst_base = format!("{base}/api/v1/instances/{inst_id}");
    assert_eq!(inst["active_tab_id"], "tab-1");
    assert_eq!(inst["tab_count"], 1);

    // 2. GET /tabs lists initial tab-1
    let list = get_ok(&format!("{inst_base}/tabs")).await;
    assert_eq!(list["instance_id"], inst_id);
    assert_eq!(list["active_tab_id"], "tab-1");
    assert_eq!(list["total"], 1);
    assert_eq!(list["tabs"][0]["tab_id"], "tab-1");
    assert_eq!(list["tabs"][0]["active"], true);

    // 3. Navigate tab-1 to /tab-alpha (sets cookie + localStorage + storage listener)
    let alpha_url = format!("http://{target_addr}/tab-alpha");
    let nav1 = post_ok(
        &format!("{inst_base}/tabs/tab-1/navigate"),
        json!({ "url": alpha_url }),
    )
    .await;
    assert_eq!(nav1["title"], "Tab Alpha");

    // 4. Create background tab-2 navigated to /tab-beta (`activate: false`)
    let beta_url = format!("http://{target_addr}/tab-beta");
    let (status, tab2) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs"),
        None,
        Some(json!({ "url": beta_url, "name": "beta-win", "activate": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create tab-2: {tab2}");
    let tab2_id = tab2["tab_id"].as_str().expect("tab2 id").to_string();
    assert_eq!(tab2_id, "tab-2");
    assert_eq!(tab2["name"], "beta-win");
    assert_eq!(tab2["title"], "Tab Beta");
    assert_eq!(tab2["active"], false);

    // Confirm tab-2 received shared session cookie set by tab-1
    let cookie_q = post_ok(
        &format!("{inst_base}/tabs/{tab2_id}/query"),
        json!({ "selector": "#echo-cookie" }),
    )
    .await;
    assert!(
        cookie_q["text"]
            .as_str()
            .unwrap_or_default()
            .contains("ctx_tok=shared42"),
        "expected tab-2 to inherit shared cookie from tab-1, got {cookie_q}"
    );

    // Confirm tab-2 sees tab-1's localStorage and writing from tab-2 fires StorageEvent in tab-1
    let ev2 = post_ok(
        &format!("{inst_base}/tabs/{tab2_id}/evaluate"),
        json!({
            "script": "const prev = localStorage.getItem('shared_key'); localStorage.setItem('shared_key', 'from_beta'); prev"
        }),
    )
    .await;
    assert_eq!(ev2["result"], "from_alpha");

    let ev1 = post_ok(
        &format!("{inst_base}/tabs/tab-1/evaluate"),
        json!({
            "script": "localStorage.getItem('shared_key') + '|' + window.storageEvents.join(',')"
        }),
    )
    .await;
    assert_eq!(ev1["result"], "from_beta|shared_key:from_alpha->from_beta");

    // 5. GET /tabs/{tab_id} and POST /tabs/{tab_id}/activate
    let info2 = get_ok(&format!("{inst_base}/tabs/{tab2_id}")).await;
    assert_eq!(info2["active"], false);
    assert_eq!(info2["title"], "Tab Beta");

    let (status, activated) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs/{tab2_id}/activate"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "activate tab-2: {activated}");
    assert_eq!(activated["active"], true);

    // Legacy active-tab endpoint now targets tab-2
    let active_title = post_ok(
        &format!("{inst_base}/evaluate"),
        json!({ "script": "document.title" }),
    )
    .await;
    assert_eq!(active_title["result"], "Tab Beta");

    // 6. Create tab-3 (`about:blank`), verify evaluable, then verify tab-4 hits 429 too_many_tabs
    let (status, tab3) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs"),
        None,
        Some(json!({ "url": "about:blank", "activate": true })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create tab-3: {tab3}");
    let tab3_id = tab3["tab_id"].as_str().expect("tab3 id").to_string();

    let blank_eval = post_ok(
        &format!("{inst_base}/tabs/{tab3_id}/evaluate"),
        json!({ "script": "1 + 2" }),
    )
    .await;
    assert_eq!(blank_eval["result"], "3");

    let (status, too_many) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(too_many["error"]["code"], "too_many_tabs");

    // 7. Validation & 404 not_found checks
    let (status, missing) = http_json(
        Method::GET,
        &format!("{inst_base}/tabs/tab-999"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"]["code"], "not_found");

    let (status, bad_url) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs/tab-1/navigate"),
        None,
        Some(json!({ "url": "file:///etc/passwd" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_url["error"]["code"], "invalid_url");

    let (status, bad_sel) = http_json(
        Method::POST,
        &format!("{inst_base}/tabs/tab-1/query"),
        None,
        Some(json!({ "selector": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_sel["error"]["code"], "invalid_selector");

    // 8. Close tab-3 and verify list updates + active_tab_id re-assigned
    let (status, closed) = http_json(
        Method::DELETE,
        &format!("{inst_base}/tabs/{tab3_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "close tab-3: {closed}");
    assert_eq!(closed["closed"], true);
    assert_eq!(closed["tab_id"], tab3_id);

    let (status, list_after) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_after["total"], 2);
    assert!(list_after["active_tab_id"].as_str().is_some());

    // 9. Unified state export contains shared cookie & updated localStorage
    let (status, exported) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/state"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let state_str = exported.to_string();
    assert!(state_str.contains("ctx_tok") && state_str.contains("shared42"));
    assert!(state_str.contains("shared_key") && state_str.contains("from_beta"));

    server.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn test_ws_multi_tab_protocol_multiplex_and_scoped() {
    let (target_addr, target_handle) = spawn_multi_tab_target_server().await;
    let mut server = TestServer::start("tabs_ws", 4, None, Vec::new()).await;
    let ws_base = server.base_ws();

    // 1. Multiplexed `/ws`: create instance with max_tabs=2 and drive tab.* RPCs
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect("connect /ws");

    let created = ws_rpc(
        &mut ws,
        "c1",
        "instance.create",
        json!({ "preset": "chrome_160_macos", "max_tabs": 2 }),
    )
    .await;
    assert_eq!(created["ok"], true, "instance.create: {created}");
    let inst_id = created["result"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["result"]["tab_count"], 1);
    assert_eq!(created["result"]["active_tab_id"], "tab-1");

    let list1 = ws_rpc(&mut ws, "l1", "tab.list", json!({ "instance_id": inst_id })).await;
    assert_eq!(list1["ok"], true);
    assert_eq!(list1["result"]["total"], 1);

    let alpha_url = format!("http://{target_addr}/tab-alpha");
    let nav1 = ws_rpc(
        &mut ws,
        "n1",
        "tab.navigate",
        json!({ "instance_id": inst_id, "tab_id": "tab-1", "url": alpha_url }),
    )
    .await;
    assert_eq!(nav1["ok"], true, "tab.navigate: {nav1}");
    assert_eq!(nav1["result"]["title"], "Tab Alpha");

    // Missing tab_id error check
    let missing_tid = ws_rpc(&mut ws, "e1", "tab.info", json!({ "instance_id": inst_id })).await;
    assert_eq!(missing_tid["ok"], false);
    assert_eq!(missing_tid["error"]["code"], "missing_tab_id");

    let _ = ws.close(None).await;

    // 2. Scoped `/ws/instances/{id}`: omit `instance_id` on every tab.* call
    let (mut scoped, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
            .await
            .expect("connect scoped ws");

    let beta_url = format!("http://{target_addr}/tab-beta");
    let created_tab = ws_rpc(
        &mut scoped,
        "t2",
        "tab.create",
        json!({ "url": beta_url, "activate": true }),
    )
    .await;
    assert_eq!(created_tab["ok"], true, "tab.create: {created_tab}");
    let tab2_id = created_tab["result"]["tab_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(tab2_id, "tab-2");
    assert_eq!(created_tab["result"]["active"], true);

    // Exceeding max_tabs=2 returns `too_many_tabs`
    let over_cap = ws_rpc(&mut scoped, "t3", "tab.create", json!({})).await;
    assert_eq!(over_cap["ok"], false);
    assert_eq!(over_cap["error"]["code"], "too_many_tabs");

    let query2 = ws_rpc(
        &mut scoped,
        "q2",
        "tab.query",
        json!({ "tab_id": tab2_id, "selector": "#panel" }),
    )
    .await;
    assert_eq!(query2["ok"], true);
    assert_eq!(query2["result"]["text"], "Beta Panel");

    let eval2 = ws_rpc(
        &mut scoped,
        "ev2",
        "tab.evaluate",
        json!({ "tab_id": tab2_id, "script": "document.title" }),
    )
    .await;
    assert_eq!(eval2["ok"], true);
    assert_eq!(eval2["result"]["result"], "Tab Beta");

    let act1 = ws_rpc(
        &mut scoped,
        "a1",
        "tab.activate",
        json!({ "tab_id": "tab-1" }),
    )
    .await;
    assert_eq!(act1["ok"], true);
    assert_eq!(act1["result"]["active"], true);

    let info1 = ws_rpc(&mut scoped, "i1", "tab.info", json!({ "tab_id": "tab-1" })).await;
    assert_eq!(info1["ok"], true);
    assert_eq!(info1["result"]["title"], "Tab Alpha");

    let closed2 = ws_rpc(
        &mut scoped,
        "cl2",
        "tab.close",
        json!({ "tab_id": tab2_id }),
    )
    .await;
    assert_eq!(closed2["ok"], true);
    assert_eq!(closed2["result"]["closed"], true);

    let list_final = ws_rpc(&mut scoped, "lf", "tab.list", json!({})).await;
    assert_eq!(list_final["ok"], true);
    assert_eq!(list_final["result"]["total"], 1);

    let _ = scoped.close(None).await;
    server.stop().await;
    target_handle.abort();
}

#[cfg(feature = "debug")]
#[tokio::test]
async fn test_debug_tab_scoped_diagnostics_and_preview() {
    let (target_addr, target_handle) = spawn_multi_tab_target_server().await;
    let token = "tab-dbg-token";
    let mut server = TestServer::start("tabs_debug", 4, Some(token.to_string()), Vec::new()).await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // Create instance & navigate tab-1 to /tab-alpha and tab-2 to /tab-gamma
    let (status, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let inst_id = inst["id"].as_str().unwrap().to_string();

    let alpha_url = format!("http://{target_addr}/tab-alpha");
    let gamma_url = format!("http://{target_addr}/tab-gamma");

    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/navigate"),
        Some(token),
        Some(json!({ "url": alpha_url })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        Some(token),
        Some(json!({ "url": gamma_url, "activate": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let tab2_id = tab2["tab_id"].as_str().unwrap().to_string();

    // Auth gate on tab-scoped debug endpoints
    for suffix in ["diagnostics", "preview"] {
        let (status, unauth) = http_json(
            Method::GET,
            &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/{suffix}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(unauth["error"]["code"], "unauthorized");
    }

    // Tab-scoped REST diagnostics isolate per-tab title & console logs
    let (status, diag1) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/diagnostics?max_boxes=25"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "diag1: {diag1}");
    assert_eq!(diag1["title"], "Tab Alpha");
    assert!(diag1["console_logs"].to_string().contains("alpha-boot-log"));
    assert!(!diag1["console_logs"].to_string().contains("gamma-boot-log"));

    let (status, diag2) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/diagnostics?max_boxes=25"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "diag2: {diag2}");
    assert_eq!(diag2["title"], "Tab Gamma");
    assert!(diag2["console_logs"].to_string().contains("gamma-boot-log"));
    assert!(!diag2["console_logs"].to_string().contains("alpha-boot-log"));

    // Tab-scoped REST preview returns `tab_id` and sanitized `sandbox_html`
    let (status, prev2) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/preview"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "prev2: {prev2}");
    assert_eq!(prev2["instance_id"], inst_id);
    assert_eq!(prev2["tab_id"], tab2_id);
    assert_eq!(prev2["title"], "Tab Gamma");
    assert!(prev2["html"].as_str().unwrap().contains("<script>"));
    assert!(
        !prev2["sandbox_html"]
            .as_str()
            .unwrap()
            .to_ascii_lowercase()
            .contains("<script")
    );

    // Unknown tab -> 404 not_found
    let (status, missing_diag) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-missing/diagnostics"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_diag["error"]["code"], "not_found");

    // WebSocket `debug.diagnostics` with `tab_id` AND `tab.diagnostics`
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}?token={token}"))
            .await
            .expect("connect scoped debug ws");

    let ws_diag1 = ws_rpc(
        &mut ws,
        "d1",
        "debug.diagnostics",
        json!({ "tab_id": "tab-1", "max_boxes": 20 }),
    )
    .await;
    assert_eq!(
        ws_diag1["ok"], true,
        "ws debug.diagnostics tab-1: {ws_diag1}"
    );
    assert_eq!(ws_diag1["result"]["title"], "Tab Alpha");

    let ws_diag2 = ws_rpc(
        &mut ws,
        "d2",
        "tab.diagnostics",
        json!({ "tab_id": tab2_id, "max_boxes": 20 }),
    )
    .await;
    assert_eq!(ws_diag2["ok"], true, "ws tab.diagnostics tab-2: {ws_diag2}");
    assert_eq!(ws_diag2["result"]["title"], "Tab Gamma");

    let _ = ws.close(None).await;
    server.stop().await;
    target_handle.abort();
}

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

    // 3. window.open() from tab-1 spawns popup visible in GET /tabs with opener_tab_id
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
