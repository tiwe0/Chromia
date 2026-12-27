//! End-to-end integration tests for `browser_oxide_server`.
//!
//! Spins up:
//! - the real `axum` control plane server on `127.0.0.1:0`
//! - a local mock target HTTP/1.1 server (cookies, headers echo, localStorage, IndexedDB)
//! - a local mock GeoIP HTTP/1.1 server (returns Japan / `Asia/Tokyo`)
//!
//! Covers:
//! 1. Full REST lifecycle: health, Bayesian fingerprint generation, profile CRUD + proxy
//!    redaction, instance launch + GeoIP calibration, navigate, query, evaluate, state
//!    export/save, profile-in-use 409 guard, destroy + relaunch persistence verification
//!    (cookies + localStorage + IndexedDB), state import, and profile deletion.
//! 2. WebSocket control protocol on both `/ws` (multiplexed) and `/ws/instances/{id}`
//!    (instance-scoped): ping, instance.create, instance.list, instance.info, page.navigate,
//!    page.evaluate, page.query, state.export, state.import, error handling, and instance.destroy.
//! 3. Security, Bearer authentication, uniform JSON error envelopes, capacity limits (429),
//!    and graceful shutdown auto-persisting & destroying active instances.

use browser_oxide_server::{serve_on_listener, AppState, ServerConfig, SERVER_VERSION};
use futures_util::{SinkExt, StreamExt};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory deleted on drop so tests leave no stray files.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "browser_oxide_server_{prefix}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Running test server handle bound to `127.0.0.1:0`.
struct TestServer {
    addr: SocketAddr,
    state: AppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
    _temp_dir: TempDir,
}

impl TestServer {
    async fn start(
        prefix: &str,
        max_instances: usize,
        api_token: Option<String>,
        geo_probe_endpoints: Vec<String>,
    ) -> Self {
        let temp_dir = TempDir::new(prefix);
        let config = ServerConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            data_dir: temp_dir.path.clone(),
            max_instances,
            geo_probe_endpoints,
            api_token,
        };
        let state = AppState::from_config(config).expect("init AppState");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("local_addr");
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let server_state = state.clone();
        let handle = tokio::spawn(async move {
            let _ = serve_on_listener(listener, server_state, async move {
                let _ = shutdown_rx.await;
            })
            .await;
        });

        Self {
            addr,
            state,
            shutdown_tx: Some(shutdown_tx),
            handle: Some(handle),
            _temp_dir: temp_dir,
        }
    }

    fn base_http(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn base_ws(&self) -> String {
        format!("ws://{}", self.addr)
    }

    async fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Minimal HTTP/1.1 client over `hyper` returning `(StatusCode, serde_json::Value)`.
async fn http_json(
    method: Method,
    url: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let raw_body = body.map(|v| serde_json::to_vec(&v).expect("serialize request body"));
    let content_type = raw_body.as_ref().map(|_| "application/json");
    http_raw(method, url, token, content_type, raw_body).await
}

async fn http_raw(
    method: Method,
    url: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Vec<u8>>,
) -> (StatusCode, Value) {
    let uri: http::Uri = url.parse().expect("valid URI");
    let host = uri.host().expect("URI host");
    let port = uri.port_u16().unwrap_or(80);
    let stream = TcpStream::connect((host, port))
        .await
        .expect("connect to test server");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let path_and_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    let mut builder = Request::builder()
        .method(method)
        .uri(path_and_query)
        .header("host", format!("{host}:{port}"));
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(ct) = content_type {
        builder = builder.header("content-type", ct);
    }
    let bytes = Bytes::from(body.unwrap_or_default());
    let req = builder.body(Full::new(bytes)).expect("build HTTP request");

    let resp = sender.send_request(req).await.expect("send HTTP request");
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .expect("read response body")
        .to_bytes();
    let json_val: Value = serde_json::from_slice(&collected).unwrap_or_else(|e| {
        panic!(
            "expected JSON response body (status {status}), got error {e}: {:?}",
            String::from_utf8_lossy(&collected)
        )
    });
    (status, json_val)
}

/// Spawns a local HTTP/1.1 mock GeoIP server returning Tokyo / Japan geolocation JSON.
async fn spawn_mock_geoip_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock geoip");
    let addr = listener.local_addr().expect("geoip local_addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"ip":"203.0.113.77","country_code":"JP","region":"Tokyo","city":"Tokyo","timezone":"Asia/Tokyo","latitude":35.6762,"longitude":139.6503,"isp":"MockJP ISP"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

/// Spawns a local HTTP/1.1 mock target application server that:
/// - on `/app`: sets `Set-Cookie: srv_sid=alpha99; Path=/`, writes `localStorage` & `indexedDB`
/// - on `/verify`: echoes received `Cookie` & `Accept-Language` headers and reads back `indexedDB`
async fn spawn_mock_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock target");
    let addr = listener.local_addr().expect("target local_addr");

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
                let req_line = lines.next().unwrap_or("GET / HTTP/1.1");
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");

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
                let accept_lang = headers.get("accept-language").cloned().unwrap_or_default();

                let (extra_headers, body) = if path.starts_with("/app") {
                    let html = format!(
                        r#"<!doctype html>
<html>
<head><title>E2E App</title></head>
<body>
  <h1 id="heading">BrowserOxide E2E</h1>
  <div id="echo-cookie">{cookie_hdr}</div>
  <div id="echo-lang">{accept_lang}</div>
  <div id="idb-status">pending</div>
  <script>
    localStorage.setItem('theme', 'dark');
    (async () => {{
      const req = indexedDB.open('e2e-db', 1);
      req.onupgradeneeded = () => {{
        req.result.createObjectStore('prefs', {{ keyPath: 'id' }});
      }};
      await new Promise((resolve, reject) => {{
        req.onsuccess = resolve;
        req.onerror = reject;
      }});
      const db = req.result;
      const tx = db.transaction('prefs', 'readwrite');
      tx.objectStore('prefs').put({{ id: 'user1', role: 'admin', count: 42 }});
      await new Promise((resolve) => {{ tx.oncomplete = resolve; }});
      document.getElementById('idb-status').textContent = 'written';
    }})();
  </script>
</body>
</html>"#
                    );
                    ("Set-Cookie: srv_sid=alpha99; Path=/\r\n", html)
                } else {
                    let html = format!(
                        r#"<!doctype html>
<html>
<head><title>E2E Verify</title></head>
<body>
  <h1 id="heading">Verify Session</h1>
  <div id="echo-cookie">{cookie_hdr}</div>
  <div id="echo-lang">{accept_lang}</div>
  <div id="idb-read">missing</div>
  <script>
    (async () => {{
      const req = indexedDB.open('e2e-db', 1);
      req.onupgradeneeded = () => {{
        if (!req.result.objectStoreNames.contains('prefs')) {{
          req.result.createObjectStore('prefs', {{ keyPath: 'id' }});
        }}
      }};
      await new Promise((resolve, reject) => {{
        req.onsuccess = resolve;
        req.onerror = reject;
      }});
      const db = req.result;
      const tx = db.transaction('prefs', 'readonly');
      const getReq = tx.objectStore('prefs').get('user1');
      await new Promise((resolve) => {{ getReq.onsuccess = resolve; }});
      if (getReq.result) {{
        document.getElementById('idb-read').textContent =
          getReq.result.role + ':' + getReq.result.count;
      }}
    }})();
  </script>
</body>
</html>"#
                    );
                    ("", html)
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

#[tokio::test]
async fn test_rest_full_lifecycle_and_state_persistence() {
    let (geo_addr, geo_handle) = spawn_mock_geoip_server().await;
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let geo_url = format!("http://{geo_addr}/geo");

    let mut server = TestServer::start("rest_e2e", 4, None, vec![geo_url.clone()]).await;
    let base = server.base_http();

    // 1. Health check
    let (status, health) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["version"], SERVER_VERSION);
    assert_eq!(health["active_instances"], 0);
    assert_eq!(health["max_instances"], 4);

    // 2. Deterministic Bayesian fingerprint preview
    let (status, fp1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/fingerprints/generate"),
        None,
        Some(json!({
            "operating_systems": ["macos"],
            "browsers": ["chrome"],
            "seed": 2026
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fp1["seed"], 2026);
    assert_eq!(fp1["profile"]["os_name"], "macOS");

    let (status, fp2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/fingerprints/generate"),
        None,
        Some(json!({
            "operating_systems": ["macos"],
            "browsers": ["chrome"],
            "seed": 2026
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fp1["profile"]["user_agent"], fp2["profile"]["user_agent"]);
    assert_eq!(fp1["profile"]["canvas_seed"], fp2["profile"]["canvas_seed"]);
    assert_eq!(fp1["profile"]["audio_seed"], fp2["profile"]["audio_seed"]);

    // 3. Create profile with Bayesian generator + proxy credentials (verify redaction!)
    let (status, created_profile) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({
            "id": "e2e-prof-1",
            "name": "E2E Windows Chrome",
            "generate": {
                "operating_systems": ["windows"],
                "browsers": ["chrome"],
                "seed": 9001
            },
            "proxy": "socks5://alice:supersecret@127.0.0.1:19090",
            "auto_calibrate_geo": true,
            "tags": ["e2e", "windows"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created_profile["id"], "e2e-prof-1");
    assert_eq!(created_profile["seed"], 9001);
    assert_eq!(created_profile["fingerprint"]["os_name"], "Windows");
    assert_eq!(created_profile["proxy"], "socks5://***@127.0.0.1:19090");
    assert!(!created_profile.to_string().contains("supersecret"));

    // 4. List & Get profiles
    let (status, listed) =
        http_json(Method::GET, &format!("{base}/api/v1/profiles"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["profiles"][0]["id"], "e2e-prof-1");

    let (status, fetched) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["proxy"], "socks5://***@127.0.0.1:19090");

    // 5. Update profile: rename, update tags, and clear proxy so local mock navigation connects directly
    let (status, updated) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        Some(json!({
            "name": "E2E Windows Chrome Updated",
            "proxy": null,
            "tags": ["e2e", "updated"],
            "notes": "calibrated via mock geo"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "E2E Windows Chrome Updated");
    assert!(updated["proxy"].is_null());
    assert_eq!(updated["notes"], "calibrated via mock geo");

    // 6. Launch instance bound to profile with GeoIP auto-calibration via ServerConfig default endpoint
    let (status, inst1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "profile_id": "e2e-prof-1",
            "auto_calibrate_geo": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {inst1}");
    let inst1_id = inst1["id"].as_str().expect("instance id").to_string();
    assert_eq!(inst1["profile_id"], "e2e-prof-1");
    assert_eq!(inst1["timezone"], "Asia/Tokyo");
    assert_eq!(inst1["language"], "ja-JP");
    assert_eq!(inst1["geo"]["country_code"], "JP");
    assert_eq!(inst1["geo"]["ip"], "203.0.113.77");

    // List & Get instance
    let (status, inst_list) =
        http_json(Method::GET, &format!("{base}/api/v1/instances"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(inst_list["total"], 1);
    assert_eq!(inst_list["instances"][0]["id"], inst1_id);

    let (status, inst_info) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst1_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(inst_info["timezone"], "Asia/Tokyo");

    // 7. Navigate to mock target `/app` (sets Set-Cookie, localStorage, IndexedDB)
    let (status, nav1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "max_iterations": 5
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate: {nav1}");
    assert_eq!(nav1["title"], "E2E App");
    assert_eq!(nav1["is_challenge"], false);

    // Query DOM selectors
    let (status, q_heading) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#heading" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(q_heading["text"], "BrowserOxide E2E");

    let (status, q_idb) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#idb-status" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(q_idb["text"], "written");

    // Verify GeoIP calibration propagated to HTTP Accept-Language + JS Intl/navigator
    let (status, q_lang) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#echo-lang" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        q_lang["text"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .starts_with("ja"),
        "expected Japanese Accept-Language, got {q_lang}"
    );

    // Evaluate JS: verify timezone/language and write client-side cookie + localStorage
    let (status, eval_tz) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/evaluate"),
        None,
        Some(json!({
            "script": "document.cookie = 'client_flag=yes; path=/'; localStorage.setItem('note', 'persisted'); Intl.DateTimeFormat().resolvedOptions().timeZone + '|' + navigator.language"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "evaluate: {eval_tz}");
    assert_eq!(eval_tz["result"], "Asia/Tokyo|ja-JP");

    // 8. Export live state and save to ProfileStore
    let (status, live_state) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst1_id}/state"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookies_arr = live_state["cookies"].as_array().expect("cookies array");
    assert!(
        cookies_arr
            .iter()
            .any(|c| c["name"] == "srv_sid" && c["value"] == "alpha99"),
        "expected srv_sid cookie in {live_state}"
    );
    assert!(
        cookies_arr
            .iter()
            .any(|c| c["name"] == "client_flag" && c["value"] == "yes"),
        "expected client_flag cookie in {live_state}"
    );
    assert!(!live_state["local_storage"].as_object().unwrap().is_empty());
    assert!(!live_state["indexed_db"].as_object().unwrap().is_empty());

    let (status, save_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/state/save"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(save_resp["saved"], true);
    assert_eq!(save_resp["profile_id"], "e2e-prof-1");

    // Verify profile cannot be deleted while bound instance is active
    let (status, conflict_err) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict_err["error"]["code"], "profile_in_use");

    // 9. Destroy instance 1 (persisting state)
    let (status, destroyed) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/{inst1_id}?save_state=true"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(destroyed["destroyed"], true);
    assert_eq!(destroyed["state_saved"], true);

    // Verify persisted state on profile endpoint
    let (status, disk_state) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1/state"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!disk_state["cookies"].as_array().unwrap().is_empty());

    // 10. Relaunch fresh instance 2 from same profile (also testing explicit `geo_probe_url` override)
    //     and verify persisted cookies, localStorage, and IndexedDB
    let (status, inst2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "profile_id": "e2e-prof-1",
            "auto_calibrate_geo": true,
            "geo_probe_url": geo_url
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "relaunch instance: {inst2}");
    assert_eq!(inst2["timezone"], "Asia/Tokyo");
    let inst2_id = inst2["id"].as_str().expect("inst2 id").to_string();

    let (status, nav2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/verify"),
            "max_iterations": 5
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate verify: {nav2}");
    assert_eq!(nav2["title"], "E2E Verify");

    // Server must have received persisted cookies in HTTP Cookie header
    let (status, echo_cookie) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/query"),
        None,
        Some(json!({ "selector": "#echo-cookie" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie_str = echo_cookie["text"].as_str().unwrap_or("");
    assert!(
        cookie_str.contains("srv_sid=alpha99") && cookie_str.contains("client_flag=yes"),
        "expected persisted cookies on HTTP request, got '{cookie_str}'"
    );

    // JS localStorage must match
    let (status, eval_ls) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/evaluate"),
        None,
        Some(json!({
            "script": "localStorage.getItem('theme') + ':' + localStorage.getItem('note')"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(eval_ls["result"], "dark:persisted");

    // IndexedDB record from session 1 must be readable in session 2
    let (status, q_idb_read) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/query"),
        None,
        Some(json!({ "selector": "#idb-read" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        q_idb_read["text"], "admin:42",
        "expected IndexedDB record persisted across relaunch"
    );

    // Test PUT /api/v1/profiles/{id}/state and POST /api/v1/instances/{id}/state/import
    let origin = format!("http://{target_addr}");
    let mut local_storage_map = serde_json::Map::new();
    local_storage_map.insert(origin, json!({ "imported_key": "imported_val" }));
    let import_payload = json!({
        "cookies": [
            {
                "name": "imported_cookie",
                "value": "ok123",
                "domain": "127.0.0.1",
                "path": "/",
                "secure": false,
                "http_only": false,
                "host_only": true
            }
        ],
        "local_storage": local_storage_map,
        "indexed_db": {}
    });
    let (status, import_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/state/import"),
        None,
        Some(import_payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(import_resp["imported"], true);

    let (status, eval_imported) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/evaluate"),
        None,
        Some(json!({ "script": "localStorage.getItem('imported_key')" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(eval_imported["result"], "imported_val");

    // Destroy instance 2
    let (status, _) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/{inst2_id}?save_state=false"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Replace profile state via PUT
    let (status, put_state_resp) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/profiles/e2e-prof-1/state"),
        None,
        Some(import_payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(put_state_resp["saved"], true);
    assert_eq!(put_state_resp["cookies"], 1);

    // 11. Delete profile and confirm 404 on subsequent GET
    let (status, del_prof) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(del_prof["deleted"], true);

    let (status, missing_prof) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_prof["error"]["code"], "not_found");

    server.stop().await;
    geo_handle.abort();
    target_handle.abort();
}

#[tokio::test]
async fn test_websocket_control_protocol() {
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let mut server = TestServer::start("ws_e2e", 4, None, Vec::new()).await;
    let ws_base = server.base_ws();

    // Helper to send a JSON RPC message and read JSON response on a WS stream.
    async fn ws_call<S>(stream: &mut S, req: Value) -> Value
    where
        S: SinkExt<WsMessage>
            + StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
            + Unpin,
        <S as futures_util::Sink<WsMessage>>::Error: std::fmt::Debug,
    {
        stream
            .send(WsMessage::Text(req.to_string().into()))
            .await
            .expect("ws send");
        while let Some(frame) = stream.next().await {
            let msg = frame.expect("ws recv");
            if let WsMessage::Text(txt) = msg {
                return serde_json::from_str(&txt).expect("parse ws response JSON");
            }
        }
        panic!("websocket closed before response");
    }

    // 1. Multiplexed `/ws` channel
    let (mut ws_mux, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect("connect /ws");

    let pong = ws_call(&mut ws_mux, json!({ "id": "r1", "method": "ping" })).await;
    assert_eq!(pong["id"], "r1");
    assert_eq!(pong["ok"], true);
    assert_eq!(pong["result"]["pong"], true);

    // Create a persistent profile via REST so we can also test `state.save` over WebSocket
    let base = server.base_http();
    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({
            "id": "ws-prof-1",
            "name": "WS Test Profile",
            "preset": "chrome_148_macos"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Create instance bound to profile via WS
    let created = ws_call(
        &mut ws_mux,
        json!({
            "id": "r2",
            "method": "instance.create",
            "params": { "profile_id": "ws-prof-1" }
        }),
    )
    .await;
    assert_eq!(created["ok"], true, "instance.create: {created}");
    let inst_id = created["result"]["id"]
        .as_str()
        .expect("ws instance id")
        .to_string();

    // List & Info
    let listed = ws_call(
        &mut ws_mux,
        json!({ "id": "r3", "method": "instance.list" }),
    )
    .await;
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["result"]["total"], 1);

    let info = ws_call(
        &mut ws_mux,
        json!({ "id": "r4", "method": "instance.info", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(info["ok"], true);
    assert_eq!(info["result"]["id"], inst_id);

    // Navigate via WS
    let nav = ws_call(
        &mut ws_mux,
        json!({
            "id": "r5",
            "method": "page.navigate",
            "params": {
                "instance_id": inst_id,
                "url": format!("http://{target_addr}/app"),
                "max_iterations": 5
            }
        }),
    )
    .await;
    assert_eq!(nav["ok"], true, "page.navigate: {nav}");
    assert_eq!(nav["result"]["title"], "E2E App");

    // Evaluate & Query via WS
    let eval = ws_call(
        &mut ws_mux,
        json!({
            "id": "r6",
            "method": "page.evaluate",
            "params": {
                "instance_id": inst_id,
                "script": "localStorage.setItem('ws_key', 'ws_val'); document.title"
            }
        }),
    )
    .await;
    assert_eq!(eval["ok"], true);
    assert_eq!(eval["result"]["result"], "E2E App");

    let query = ws_call(
        &mut ws_mux,
        json!({
            "id": "r7",
            "method": "page.query",
            "params": { "instance_id": inst_id, "selector": "#heading" }
        }),
    )
    .await;
    assert_eq!(query["ok"], true);
    assert_eq!(query["result"]["text"], "BrowserOxide E2E");

    // Export state via WS
    let exported = ws_call(
        &mut ws_mux,
        json!({ "id": "r8", "method": "state.export", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(exported["ok"], true);
    let ls_json = exported["result"]["local_storage"].to_string();
    assert!(
        ls_json.contains("ws_key") && ls_json.contains("ws_val"),
        "expected ws_key in exported localStorage: {ls_json}"
    );

    // Import state via WS
    let ws_origin = format!("http://{target_addr}");
    let mut ws_ls_map = serde_json::Map::new();
    ws_ls_map.insert(ws_origin, json!({ "ws_imported": "yes" }));
    let imported = ws_call(
        &mut ws_mux,
        json!({
            "id": "r8b",
            "method": "state.import",
            "params": {
                "instance_id": inst_id,
                "state": {
                    "cookies": [],
                    "local_storage": ws_ls_map,
                    "indexed_db": {}
                }
            }
        }),
    )
    .await;
    assert_eq!(imported["ok"], true, "state.import: {imported}");
    assert_eq!(imported["result"]["imported"], true);

    // Save state to bound profile via WS
    let saved = ws_call(
        &mut ws_mux,
        json!({ "id": "r8c", "method": "state.save", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(saved["ok"], true, "state.save: {saved}");
    assert_eq!(saved["result"]["saved"], true);
    assert_eq!(saved["result"]["profile_id"], "ws-prof-1");

    // Malformed JSON and unknown method keep connection alive with structured error
    ws_mux
        .send(WsMessage::Text("{not valid json".into()))
        .await
        .expect("send malformed");
    let bad_json_resp: Value = match ws_mux.next().await.unwrap().unwrap() {
        WsMessage::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("unexpected frame: {other:?}"),
    };
    assert_eq!(bad_json_resp["ok"], false);
    assert_eq!(bad_json_resp["error"]["code"], "invalid_json");

    let unknown = ws_call(&mut ws_mux, json!({ "id": "r9", "method": "nope.method" })).await;
    assert_eq!(unknown["id"], "r9");
    assert_eq!(unknown["ok"], false);
    assert_eq!(unknown["error"]["code"], "unknown_method");

    // 2. Instance-scoped `/ws/instances/{id}` channel
    let (mut ws_scoped, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
            .await
            .expect("connect /ws/instances/{id}");

    // Omit `instance_id` in params — defaults to path `{id}`
    let scoped_eval = ws_call(
        &mut ws_scoped,
        json!({
            "id": "s1",
            "method": "page.evaluate",
            "params": { "script": "localStorage.getItem('ws_imported')" }
        }),
    )
    .await;
    assert_eq!(scoped_eval["ok"], true);
    assert_eq!(scoped_eval["result"]["result"], "yes");

    // Mismatched `instance_id` on scoped socket is rejected
    let mismatch = ws_call(
        &mut ws_scoped,
        json!({
            "id": "s2",
            "method": "instance.info",
            "params": { "instance_id": "other-instance" }
        }),
    )
    .await;
    assert_eq!(mismatch["ok"], false);
    assert_eq!(mismatch["error"]["code"], "instance_id_mismatch");

    // Destroy via scoped WS without passing `instance_id`
    let destroyed = ws_call(
        &mut ws_scoped,
        json!({ "id": "s3", "method": "instance.destroy", "params": {} }),
    )
    .await;
    assert_eq!(destroyed["ok"], true);
    assert_eq!(destroyed["result"]["destroyed"], true);
    assert_eq!(destroyed["result"]["instance_id"], inst_id);

    // Unknown instance on `/ws/instances/{id}` is rejected with HTTP 404 before upgrade
    let err = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/missing-id"))
        .await
        .expect_err("expected 404 on unknown instance WS");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
        other => panic!("expected HTTP 404 error, got {other:?}"),
    }

    let _ = ws_scoped.close(None).await;
    let _ = ws_mux.close(None).await;
    server.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn test_bearer_auth_validation_capacity_and_graceful_shutdown() {
    let token = "secret-bearer-token-2026";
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

    // Query fallback `?token=` works on /ws
    let (mut ws_query, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws?token={token}"))
        .await
        .expect("connect /ws with ?token=");
    ws_query
        .send(WsMessage::Text(r#"{"id":2,"method":"ping"}"#.into()))
        .await
        .unwrap();
    let frame = ws_query.next().await.unwrap().unwrap();
    let parsed: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(parsed["ok"], true);

    // 4. Malformed JSON, path traversal profile ID, and unknown route return uniform JSON errors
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
        Some(json!({ "id": "../escape", "preset": "chrome_148_macos" })),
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
        Some(json!({ "preset": "chrome_148_macos" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, cap_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "preset": "chrome_148_windows" })),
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
