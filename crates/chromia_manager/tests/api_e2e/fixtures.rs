//! Shared hermetic test fixtures: ephemeral `TestServer`, HTTP/1.1 client helpers,
//! mock GeoIP server, and mock target application server.

use chromia::net::proxy::ProxyConfig;
use chromia_manager::{AppState, ServerConfig, serve_on_listener};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory deleted on drop so tests leave no stray files.
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "chromia_manager_{prefix}_{}_{}",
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
pub(crate) struct TestServer {
    addr: SocketAddr,
    pub(crate) state: AppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
    _temp_dir: TempDir,
}

impl TestServer {
    pub(crate) async fn start(
        prefix: &str,
        max_instances: usize,
        api_token: Option<String>,
        geo_probe_endpoints: Vec<String>,
    ) -> Self {
        Self::start_with_default_proxy(prefix, max_instances, api_token, geo_probe_endpoints, None)
            .await
    }

    pub(crate) async fn start_with_default_proxy(
        prefix: &str,
        max_instances: usize,
        api_token: Option<String>,
        geo_probe_endpoints: Vec<String>,
        default_proxy: Option<ProxyConfig>,
    ) -> Self {
        Self::start_with_proxy_and_bypass(
            prefix,
            max_instances,
            api_token,
            geo_probe_endpoints,
            default_proxy,
            Vec::new(),
        )
        .await
    }

    pub(crate) async fn start_with_proxy_and_bypass(
        prefix: &str,
        max_instances: usize,
        api_token: Option<String>,
        geo_probe_endpoints: Vec<String>,
        default_proxy: Option<ProxyConfig>,
        default_proxy_bypass: Vec<String>,
    ) -> Self {
        let temp_dir = TempDir::new(prefix);
        let config = ServerConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            data_dir: temp_dir.path.clone(),
            max_instances,
            geo_probe_endpoints,
            api_token,
            default_proxy,
            default_proxy_bypass,
            ..ServerConfig::default()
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

    pub(crate) fn base_http(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub(crate) fn base_ws(&self) -> String {
        format!("ws://{}", self.addr)
    }

    pub(crate) async fn stop(&mut self) {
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
pub(crate) async fn http_json(
    method: Method,
    url: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let raw_body = body.map(|v| serde_json::to_vec(&v).expect("serialize request body"));
    let content_type = raw_body.as_ref().map(|_| "application/json");
    http_raw(method, url, token, content_type, raw_body).await
}

pub(crate) async fn http_raw(
    method: Method,
    url: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Vec<u8>>,
) -> (StatusCode, Value) {
    let (status, _headers, collected) =
        http_raw_response(method, url, token, content_type, body).await;
    let json_val: Value = serde_json::from_slice(&collected).unwrap_or_else(|e| {
        panic!(
            "expected JSON response body (status {status}), got error {e}: {:?}",
            String::from_utf8_lossy(&collected)
        )
    });
    (status, json_val)
}

/// Low-level HTTP/1.1 client returning raw `(StatusCode, HeaderMap, Vec<u8>)` for testing
/// HTML/CSS/JS responses and security headers in addition to JSON endpoints.
pub(crate) async fn http_raw_response(
    method: Method,
    url: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Vec<u8>>,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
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
    let headers = resp.headers().clone();
    let collected = resp
        .into_body()
        .collect()
        .await
        .expect("read response body")
        .to_bytes()
        .to_vec();
    (status, headers, collected)
}

/// Spawns a local HTTP/1.1 mock GeoIP server returning Tokyo / Japan geolocation JSON.
pub(crate) async fn spawn_mock_geoip_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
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
pub(crate) async fn spawn_mock_target_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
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
  <h1 id="heading">Chromia E2E</h1>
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

/// Spawns a local TCP tarpit server that accepts incoming connections, signals `accepted`,
/// and holds each socket open without writing any response bytes until the task is aborted.
pub(crate) async fn spawn_tarpit_server() -> (SocketAddr, Arc<Notify>, tokio::task::JoinHandle<()>)
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind tarpit server");
    let addr = listener.local_addr().expect("tarpit local_addr");
    let accepted = Arc::new(Notify::new());
    let accepted_clone = accepted.clone();

    let handle = tokio::spawn(async move {
        let mut held_streams = Vec::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            accepted_clone.notify_waiters();
            // Keep the accepted stream alive without writing so HTTP clients block waiting
            // for response headers until their timeout or cancellation triggers.
            held_streams.push(stream);
        }
    });

    (addr, accepted, handle)
}
