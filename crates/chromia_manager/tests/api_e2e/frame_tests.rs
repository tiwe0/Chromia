//! End-to-end REST & WebSocket tests for Wave IV iframe enumeration and
//! targeting (`GET /frames`, `GET /tabs/{tab_id}/frames`, optional `frame` on
//! `/evaluate`, `/query`, `/click`, `/type`, `/scroll`, `/wait_for`, WS
//! `page.frames` / `tab.frames`, Bearer auth, `404 frame_not_found`, and
//! cross-origin login form E2E).

use std::net::SocketAddr;

use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::fixtures::{TestServer, http_json};

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String, String)> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let head = String::from_utf8_lossy(&raw[..pos]);
            for line in head.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_len
        {
            break;
        }
    }
    let end = header_end?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("GET").to_string();
    let path = first.next().unwrap_or("/").to_string();
    let body_end = (end + content_len).min(raw.len());
    let body = String::from_utf8_lossy(&raw[end..body_end]).to_string();
    Some((method, path, body))
}

async fn write_http_ok(stream: &mut tokio::net::TcpStream, ct: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

async fn spawn_dual_origin_frame_servers() -> (
    SocketAddr,
    SocketAddr,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let auth_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind auth B");
    let auth_addr = auth_listener.local_addr().unwrap();
    let host_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind host A");
    let host_addr = host_listener.local_addr().unwrap();

    let auth_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = auth_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let Some((_method, path, body_in)) = read_http_request(&mut stream).await else {
                    return;
                };
                let (ct, body) = if path == "/auth/submit" {
                    let v: Value = serde_json::from_str(&body_in).unwrap_or(Value::Null);
                    (
                        "application/json",
                        json!({ "ok": true, "user": v["user"].as_str().unwrap_or("") }).to_string(),
                    )
                } else {
                    (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head><style>body{margin:0;height:1400px;} #user,#pass,#login-btn{display:block;width:160px;height:30px;margin:6px;}</style></head>
<body>
  <h2 id="auth-h2">External Login</h2>
  <form id="login-form">
    <input id="user" type="text" value="" />
    <input id="pass" type="password" value="" />
    <button id="login-btn" type="submit">Sign In</button>
  </form>
  <div id="auth-out"></div>
  <script>
    window.__trusted = { click: false, input: false, wheel: false };
    document.getElementById('user').addEventListener('input', (e) => { if (e.isTrusted) window.__trusted.input = true; });
    window.addEventListener('wheel', (e) => { if (e.isTrusted) window.__trusted.wheel = true; });
    document.getElementById('login-btn').addEventListener('click', (e) => { if (e.isTrusted) window.__trusted.click = true; });
    document.getElementById('login-form').addEventListener('submit', async (e) => {
      e.preventDefault();
      const resp = await fetch('/auth/submit', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ user: document.getElementById('user').value }),
      });
      const data = await resp.json();
      setTimeout(() => {
        const div = document.createElement('div');
        div.id = 'signed-in';
        div.textContent = 'signed:' + data.user;
        document.getElementById('auth-out').appendChild(div);
      }, 25);
    });
  </script>
</body>
</html>"#
                            .to_string(),
                    )
                };
                write_http_ok(&mut stream, ct, &body).await;
            });
        }
    });

    let auth_url = format!("http://{auth_addr}/login");
    let host_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = host_listener.accept().await else {
                break;
            };
            let auth_url = auth_url.clone();
            tokio::spawn(async move {
                let Some((_method, path, _)) = read_http_request(&mut stream).await else {
                    return;
                };
                let body = match path.as_str() {
                    "/outer" => r#"<!doctype html><html><body>
                        <p id="o">outer</p>
                        <iframe id="inner" name="nestedInner" src="/inner"></iframe>
                    </body></html>"#
                        .to_string(),
                    "/inner" => r#"<!doctype html><html><body>
                        <p id="nested-p">deep-secret</p>
                        <button id="nested-btn" type="button">Ping</button>
                        <select id="nested-sel"><option value="one">One</option><option value="two">Two</option></select>
                        <input id="nested-file" type="file" />
                        <script>
                          document.getElementById('nested-btn').addEventListener('click', () => {
                            document.getElementById('nested-p').textContent = 'pinged-ok';
                          });
                        </script>
                    </body></html>"#
                        .to_string(),
                    _ => format!(
                        r#"<!doctype html><html><head><title>API Frame Host</title>
                        <style>#xo-login {{ position: absolute; left: 80px; top: 60px; width: 380px; height: 260px; }}</style>
                        </head><body>
                          <h1>API Host</h1>
                          <iframe id="outer" name="outerBox" src="/outer"></iframe>
                          <iframe id="xo-login" name="xoLogin" src="{auth_url}"></iframe>
                        </body></html>"#
                    ),
                };
                write_http_ok(&mut stream, "text/html; charset=utf-8", &body).await;
            });
        }
    });

    (host_addr, auth_addr, host_task, auth_task)
}

async fn ws_call(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    let payload = json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(WsMessage::Text(payload.into()))
        .await
        .expect("send ws");
    let msg = ws.next().await.expect("ws frame").expect("ws ok");
    let text = msg.into_text().expect("ws text");
    serde_json::from_str(&text).expect("parse ws json")
}

#[tokio::test]
async fn rest_and_ws_frames_auth_404_and_cross_origin_login_e2e() {
    let (host_addr, _auth_addr, _host_task, _auth_task) = spawn_dual_origin_frame_servers().await;
    let token = "wave4-secret-token";
    let mut server = TestServer::start("frames", 4, Some(token.to_string()), vec![]).await;
    let base = server.base_http();
    let page_url = format!("http://{host_addr}/");

    // 1. Create instance & navigate
    let (st, created) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "created={created}");
    let inst_id = created["id"].as_str().unwrap().to_string();

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        Some(token),
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Bearer auth guard on /frames and /tabs/{tab_id}/frames
    let (unauth_st, unauth_body) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/frames"),
        None,
        None,
    )
    .await;
    assert_eq!(unauth_st, StatusCode::UNAUTHORIZED);
    assert_eq!(unauth_body["error"]["code"], "unauthorized");

    let (unauth_tab_st, _) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/frames"),
        None,
        None,
    )
    .await;
    assert_eq!(unauth_tab_st, StatusCode::UNAUTHORIZED);

    // 3. List frames via REST (active tab + tab-scoped)
    let (st, listed) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/frames"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "listed={listed}");
    assert_eq!(
        listed["total"], 3,
        "expected outer + inner + xoLogin: {listed}"
    );
    let frames = listed["frames"].as_array().unwrap();
    let xo = frames
        .iter()
        .find(|f| f["name"] == "xoLogin")
        .expect("xoLogin frame");
    assert_eq!(xo["same_origin"], false);
    assert!((xo["rect"]["x"].as_f64().unwrap() - 80.0).abs() < 2.0);

    let (st, tab_listed) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/frames"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tab_listed["tab_id"], "tab-1");
    assert_eq!(tab_listed["total"], 3);

    // 4. Cross-origin login form E2E via REST optional `frame` field
    let xo_frame = json!({ "name": "xoLogin" });
    let (st, typed) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/type"),
        Some(token),
        Some(json!({ "selector": "#user", "text": "alice", "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "typed={typed}");
    assert_eq!(typed["typed_chars"], 5);

    let (st, clicked) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#login-btn", "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "clicked={clicked}");
    assert!(clicked["x"].as_f64().unwrap() >= 80.0);
    assert!(clicked["y"].as_f64().unwrap() >= 60.0);

    let (st, waited) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/wait_for"),
        Some(token),
        Some(json!({ "selector": "#signed-in", "timeout_ms": 3000, "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "waited={waited}");
    assert_eq!(waited["matched"], true);

    let (st, queried) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/query"),
        Some(token),
        Some(json!({ "selector": "#signed-in", "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "queried={queried}");
    assert_eq!(queried["text"], "signed:alice");

    let (st, scrolled) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/scroll"),
        Some(token),
        Some(json!({ "delta_y": 240.0, "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scrolled={scrolled}");
    assert!(scrolled["scroll_y"].as_f64().unwrap() > 0.0);

    let (st, evaled) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/evaluate"),
        Some(token),
        Some(json!({
            "script": "Promise.resolve(JSON.stringify(window.__trusted))",
            "await_promise": true,
            "frame": xo_frame,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "evaled={evaled}");
    let trusted: Value = serde_json::from_str(evaled["result"].as_str().unwrap()).unwrap();
    assert_eq!(trusted["click"], true);
    assert_eq!(trusted["input"], true);
    assert_eq!(trusted["wheel"], true);

    // 5. 404 frame_not_found + 400 invalid_frame_target
    let (st, not_found) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate"),
        Some(token),
        Some(json!({ "script": "1+1", "frame": { "name": "missing-frame" } })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "not_found={not_found}");
    assert_eq!(not_found["error"]["code"], "frame_not_found");

    let (st, invalid) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/click"),
        Some(token),
        Some(json!({ "selector": "#btn", "frame": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "invalid={invalid}");
    assert_eq!(invalid["error"]["code"], "invalid_frame_target");

    // 6. WebSocket RPC (/ws/instances/{id}): page.frames, tab.frames, nested selector_chain
    let ws_url = format!("{}/ws/instances/{inst_id}?token={token}", server.base_ws());
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("connect ws");

    let ws_frames = ws_call(&mut ws, "f1", "page.frames", json!({})).await;
    assert_eq!(ws_frames["ok"], true, "ws_frames={ws_frames}");
    assert_eq!(ws_frames["result"]["total"], 3);

    let ws_tab_frames = ws_call(&mut ws, "f2", "tab.frames", json!({ "tab_id": "tab-1" })).await;
    assert_eq!(ws_tab_frames["ok"], true, "ws_tab_frames={ws_tab_frames}");
    assert_eq!(ws_tab_frames["result"]["total"], 3);

    let nested = json!({ "selector_chain": ["iframe#outer", "iframe#inner"] });
    let ws_q1 = ws_call(
        &mut ws,
        "f3",
        "page.query",
        json!({ "selector": "#nested-p", "frame": nested }),
    )
    .await;
    assert_eq!(ws_q1["ok"], true, "ws_q1={ws_q1}");
    assert_eq!(ws_q1["result"]["text"], "deep-secret");

    let ws_click = ws_call(
        &mut ws,
        "f4",
        "tab.click",
        json!({ "tab_id": "tab-1", "selector": "#nested-btn", "frame": nested }),
    )
    .await;
    assert_eq!(ws_click["ok"], true, "ws_click={ws_click}");

    let ws_eval = ws_call(
        &mut ws,
        "f5",
        "page.evaluate",
        json!({ "script": "document.getElementById('nested-p').textContent", "frame": nested }),
    )
    .await;
    assert_eq!(ws_eval["ok"], true, "ws_eval={ws_eval}");
    assert_eq!(ws_eval["result"]["result"], "pinged-ok");

    let ws_missing = ws_call(
        &mut ws,
        "f6",
        "page.query",
        json!({ "selector": "#x", "frame": { "frame_id": "frame-999999" } }),
    )
    .await;
    assert_eq!(ws_missing["ok"], false);
    assert_eq!(ws_missing["error"]["code"], "frame_not_found");

    // 6b. Wave I hover / press (literal " ") / select_option with optional `frame`
    let (st, hov_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/hover"),
        Some(token),
        Some(json!({ "selector": "#nested-btn", "humanize": false, "frame": nested })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "hov_resp={hov_resp}");
    assert_eq!(hov_resp["hovered"], true);

    let (st, press_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/press"),
        Some(token),
        Some(json!({ "key": " ", "selector": "#user", "humanize": false, "frame": xo_frame })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "press_resp={press_resp}");
    assert_eq!(press_resp["key"], " ");
    assert_eq!(press_resp["code"], "Space");

    let ws_sel = ws_call(
        &mut ws,
        "f7",
        "tab.select_option",
        json!({ "tab_id": "tab-1", "selector": "#nested-sel", "labels": ["Two"], "frame": nested }),
    )
    .await;
    assert_eq!(ws_sel["ok"], true, "ws_sel={ws_sel}");
    assert_eq!(ws_sel["result"]["selected_values"], json!(["two"]));

    // 6c. Wave III set_input_files with `frame` (base64-only + filesystem_path_forbidden!)
    let (st, bad_path) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#nested-file",
            "files": [{ "name": "x.txt", "path": "/etc/passwd" }],
            "frame": nested,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "bad_path={bad_path}");
    assert_eq!(bad_path["error"]["code"], "filesystem_path_forbidden");

    let (st, up_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/tab-1/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#nested-file",
            "files": [{ "name": "doc.txt", "mime_type": "text/plain", "content_base64": "aGVsbG8=" }],
            "frame": nested,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "up_resp={up_resp}");
    assert_eq!(up_resp["file_count"], 1);
    assert_eq!(up_resp["file_names"], json!(["doc.txt"]));

    let ws_file_txt = ws_call(
        &mut ws,
        "f8",
        "page.evaluate",
        json!({
            "script": "document.getElementById('nested-file').files[0].text()",
            "await_promise": true,
            "frame": nested,
        }),
    )
    .await;
    assert_eq!(ws_file_txt["ok"], true, "ws_file_txt={ws_file_txt}");
    assert_eq!(ws_file_txt["result"]["result"], "hello");

    let _ = ws.close(None).await;

    // 7. Multiplexed /ws endpoint with explicit `instance_id`
    let mux_url = format!("{}/ws?token={token}", server.base_ws());
    let (mut mux_ws, _) = tokio_tungstenite::connect_async(&mux_url)
        .await
        .expect("connect mux ws");
    let mux_frames = ws_call(
        &mut mux_ws,
        "m1",
        "page.frames",
        json!({ "instance_id": inst_id }),
    )
    .await;
    assert_eq!(mux_frames["ok"], true, "mux_frames={mux_frames}");
    assert_eq!(mux_frames["result"]["total"], 3);
    let _ = mux_ws.close(None).await;
    server.stop().await;
}
