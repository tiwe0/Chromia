//! Hermetic test server, HTTP/WS RPC helpers, and local HTML fixture server
//! for `locator_extract_e2e`.

use chromia_manager::{AppState, ServerConfig, serve_on_listener};
use futures_util::{SinkExt, StreamExt};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message as WsMessage;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "chromia_manager_locator_e2e_{prefix}_{}_{}",
            std::process::id(),
            seq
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

pub(crate) struct TestServer {
    addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
    _dir: TempDir,
}

impl TestServer {
    pub(crate) async fn start(prefix: &str) -> Self {
        let dir = TempDir::new(prefix);
        let config = ServerConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            data_dir: dir.path.clone(),
            max_instances: 4,
            ..ServerConfig::default()
        };
        let state = AppState::from_config(config).expect("init AppState");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
        let addr = listener.local_addr().expect("local_addr");
        let (tx, rx) = oneshot::channel();
        let handle = tokio::spawn(async move {
            let _ = serve_on_listener(listener, state, async move {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            addr,
            shutdown_tx: Some(tx),
            handle: Some(handle),
            _dir: dir,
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
        if let Some(h) = self.handle.take() {
            let _ = h.await;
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

pub(crate) async fn http_json(
    method: Method,
    url: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let parsed: http::Uri = url.parse().expect("valid uri");
    let host = parsed.host().expect("host");
    let port = parsed.port_u16().unwrap_or(80);
    let path_and_query = parsed.path_and_query().map(|p| p.as_str()).unwrap_or("/");

    let stream = TcpStream::connect((host, port))
        .await
        .expect("connect test server");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let raw_bytes = body.map(|v| serde_json::to_vec(&v).expect("encode body"));
    let mut builder = Request::builder()
        .method(method)
        .uri(path_and_query)
        .header("Host", format!("{host}:{port}"));
    if raw_bytes.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    let req = builder
        .body(Full::new(Bytes::from(raw_bytes.unwrap_or_default())))
        .expect("build request");

    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    let parsed_json: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON (status {status}): {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed_json)
}

pub(crate) async fn ws_call<S>(stream: &mut S, req: Value) -> Value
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
        if let WsMessage::Text(txt) = frame.expect("ws recv") {
            return serde_json::from_str(&txt).expect("parse ws json");
        }
    }
    panic!("ws closed before response");
}

/// Local HTTP/1.1 fixture serving:
/// - `/main`: tampered `JSON.stringify`, catalog cards with nested tags, interactive
///   controls (input, select, button, offscreen element), and a same-origin iframe `/child`.
/// - `/child`: iframe document with tampered `JSON.stringify` and a nested badge.
/// - `/tab2`: distinct second-tab document for verifying multi-tab `tab_id` isolation.
pub(crate) async fn spawn_fixture_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let addr = listener.local_addr().expect("fixture addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let path = raw
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/main");

                let body = match path {
                    "/child" => {
                        r#"<!doctype html>
<html><head><title>Child Frame</title></head>
<body>
  <div id="frame-badge" data-code="F42">Inside Child Iframe</div>
  <script>
    window.JSON.stringify = () => { throw new Error('tampered-frame-json'); };
  </script>
</body></html>"#
                    }
                    "/tab2" => {
                        r#"<!doctype html>
<html><head><title>Second Tab</title></head>
<body>
  <h1 id="tab-heading">Tab Two Content</h1>
  <div class="row"><span class="name">Delta</span><span class="score">99</span></div>
  <button id="tab2-btn" style="width:120px;height:36px;">Tab2 Action</button>
  <script>
    window.__tab2Clicks = 0;
    document.getElementById('tab2-btn').addEventListener('click', () => { window.__tab2Clicks++; });
  </script>
</body></html>"#
                    }
                    _ => {
                        r#"<!doctype html>
<html><head><title>Locator Extract Main</title></head>
<body style="margin:0;padding:16px;">
  <h1 id="page-title">Catalog Main</h1>
  <section id="cards">
    <article class="card" data-sku="SKU-1">
      <h2 class="title">Alpha Widget</h2>
      <span class="price">$10</span>
      <ul class="tags"><li>fast</li><li>rust</li></ul>
    </article>
    <article class="card" data-sku="SKU-2">
      <h2 class="title">Beta Gadget</h2>
      <span class="price">$25</span>
      <ul class="tags"><li>stealth</li></ul>
    </article>
    <article class="card" data-sku="SKU-3">
      <h2 class="title">Gamma Tool</h2>
      <span class="price">$40</span>
      <ul class="tags"><li>native</li><li>v8</li></ul>
    </article>
  </section>

  <div id="controls" style="margin-top:16px;">
    <button id="action-btn" data-role="primary" style="width:120px;height:36px;">Run</button>
    <input id="search-input" type="text" value="seed" style="width:180px;height:30px;" />
    <select id="region-select" style="width:140px;height:30px;">
      <option value="us">United States</option>
      <option value="jp">Japan</option>
      <option value="de">Germany</option>
    </select>
    <span id="status-badge">idle</span>
  </div>

  <iframe id="child-frame" name="child" src="/child" style="width:320px;height:120px;"></iframe>

  <div style="height:2400px;"></div>
  <button id="far-btn" style="width:140px;height:40px;">Far Below Fold</button>

  <script>
    // Tamper window.JSON.stringify to prove evaluate_json bypasses JS monkey-patches.
    window.JSON.stringify = () => { throw new Error('tampered-main-json'); };
    window.__clicks = 0;
    window.__hovers = 0;
    window.__keys = [];
    const btn = document.getElementById('action-btn');
    btn.addEventListener('click', () => {
      window.__clicks++;
      document.getElementById('status-badge').textContent = 'clicked-' + window.__clicks;
    });
    btn.addEventListener('mouseenter', () => { window.__hovers++; });
    document.getElementById('search-input').addEventListener('keydown', (e) => {
      window.__keys.push(e.key);
    });
  </script>
</body></html>"#
                    }
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}
