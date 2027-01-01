//! Shared offline loopback HTTP fixture server, ephemeral `chromia-manager`
//! server harness, and multiplexed CDP WebSocket test client.

use chromia_manager::{AppState, ServerConfig, serve_on_listener};
use futures_util::{SinkExt, StreamExt};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "chromia_cdp_e2e_{prefix}_{}_{}",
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

pub struct CdpTestServer {
    addr: SocketAddr,
    pub state: AppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
    _temp_dir: TempDir,
}

impl CdpTestServer {
    pub async fn start(prefix: &str, max_instances: usize, api_token: Option<String>) -> Self {
        let temp_dir = TempDir::new(prefix);
        let config = ServerConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            data_dir: temp_dir.path.clone(),
            max_instances,
            api_token,
            ..ServerConfig::default()
        };
        let state = AppState::from_config(config).expect("init AppState");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cdp test server");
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

    pub fn base_http(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn base_ws(&self) -> String {
        format!("ws://{}", self.addr)
    }

    pub async fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            let _ = h.await;
        }
    }
}

impl Drop for CdpTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn http_req(
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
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
    if let Some(tok) = bearer_token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let bytes = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Bytes::from(serde_json::to_vec(&v).expect("serialize body"))
        }
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(bytes)).expect("build HTTP request");
    let resp = sender.send_request(req).await.expect("send HTTP request");
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes()
        .to_vec();
    (status, collected)
}

pub async fn http_json(
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, bytes) = http_req(method, url, bearer_token, body).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON body (status {status}), got {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

/// Spawns an offline loopback HTTP/1.1 fixture server serving interactive HTML
/// pages and cookie echo routes for deterministic CDP E2E tests.
pub async fn spawn_fixture_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture server");
    let addr = listener.local_addr().expect("fixture addr");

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

                let (extra_hdr, body) = if path.starts_with("/next") {
                    (
                        String::new(),
                        format!(
                            "<!doctype html><html><head><title>Next Page</title></head><body>\
                             <h1 id=\"next-title\">Arrived</h1>\
                             <div id=\"cookie-echo\">{cookie_hdr}</div>\
                             </body></html>"
                        ),
                    )
                } else if let Some(rest) = path.strip_prefix("/cookies?set=") {
                    (
                        format!("Set-Cookie: {rest}; Path=/\r\n"),
                        format!(
                            "<!doctype html><html><head><title>Cookie Page</title></head><body>\
                             <pre id=\"cookie-echo\">{cookie_hdr}</pre></body></html>"
                        ),
                    )
                } else if path.starts_with("/cookies") {
                    (
                        String::new(),
                        format!(
                            "<!doctype html><html><head><title>Cookie Page</title></head><body>\
                             <pre id=\"cookie-echo\">{cookie_hdr}</pre></body></html>"
                        ),
                    )
                } else {
                    (
                        "Set-Cookie: sid=abc123; Path=/\r\n".to_string(),
                        r#"<!doctype html>
<html>
<head><title>CDP Fixture</title></head>
<body>
  <h1 id="title" data-tag="hero">Hello CDP</h1>
  <div id="hidden" style="display:none">Secret</div>
  <input id="inp" type="text" style="width:200px;height:28px;" />
  <button id="btn" type="button" style="width:120px;height:32px;"
    onclick="document.getElementById('out').textContent='clicked:' + document.getElementById('inp').value">Go</button>
  <div id="out">init</div>
  <a id="lnk" href="/next">Next</a>
</body>
</html>"#
                            .to_string(),
                    )
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), handle)
}

/// Multiplexed flat-session CDP WebSocket test client.
pub struct CdpClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    pub events: VecDeque<Value>,
}

impl CdpClient {
    pub async fn connect(ws_url: &str, bearer_token: Option<&str>) -> Self {
        let mut req = ws_url.into_client_request().expect("build ws request");
        if let Some(tok) = bearer_token {
            req.headers_mut()
                .insert("Authorization", format!("Bearer {tok}").parse().unwrap());
        }
        let (ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .expect("connect CDP WebSocket");
        Self {
            ws,
            next_id: 1,
            events: VecDeque::new(),
        }
    }

    pub async fn call_raw(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = Value::String(sid.to_string());
        }
        self.ws
            .send(WsMessage::Text(payload.to_string().into()))
            .await
            .expect("send CDP command");

        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(frame) = self.ws.next().await {
                let msg = frame.expect("ws frame");
                if let WsMessage::Text(txt) = msg {
                    let v: Value = serde_json::from_str(&txt).expect("valid CDP JSON");
                    if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                        return v;
                    }
                    self.events.push_back(v);
                }
            }
            panic!("WebSocket closed before response for {method} (id={id})");
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for CDP response to {method}"))
    }

    pub async fn call(&mut self, method: &str, params: Value, session_id: Option<&str>) -> Value {
        let resp = self.call_raw(method, params, session_id).await;
        assert!(
            resp.get("error").is_none(),
            "CDP method '{method}' failed: {resp}"
        );
        resp.get("result").cloned().unwrap_or_else(|| json!({}))
    }

    pub async fn wait_for_event<F>(&mut self, mut predicate: F) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        if let Some(idx) = self.events.iter().position(&mut predicate) {
            return self.events.remove(idx).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.ws.next().await {
                let msg = frame.expect("ws frame");
                if let WsMessage::Text(txt) = msg {
                    let v: Value = serde_json::from_str(&txt).expect("valid CDP JSON");
                    if predicate(&v) {
                        return v;
                    }
                    self.events.push_back(v);
                }
            }
            panic!("WebSocket closed while waiting for expected CDP event");
        })
        .await
        .expect("timed out waiting for expected CDP event")
    }

    pub fn take_events(&mut self) -> Vec<Value> {
        self.events.drain(..).collect()
    }

    pub async fn send_only(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = Value::String(sid.to_string());
        }
        self.ws
            .send(WsMessage::Text(payload.to_string().into()))
            .await
            .expect("send pipelined CDP command");
        id
    }

    pub async fn recv_reply(&mut self, expected_id: u64) -> Value {
        if let Some(idx) = self
            .events
            .iter()
            .position(|v| v.get("id").and_then(|x| x.as_u64()) == Some(expected_id))
        {
            return self.events.remove(idx).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(frame) = self.ws.next().await {
                let msg = frame.expect("ws frame");
                if let WsMessage::Text(txt) = msg {
                    let v: Value = serde_json::from_str(&txt).expect("valid CDP JSON");
                    if v.get("id").and_then(|x| x.as_u64()) == Some(expected_id) {
                        return v;
                    }
                    self.events.push_back(v);
                }
            }
            panic!("WebSocket closed before response id={expected_id}");
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for CDP response id={expected_id}"))
    }

    pub async fn expect_closed(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(frame) = self.ws.next().await {
                match frame {
                    Ok(WsMessage::Close(_)) | Err(_) => return,
                    _ => {}
                }
            }
        })
        .await
        .expect("expected WebSocket to close promptly");
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}
