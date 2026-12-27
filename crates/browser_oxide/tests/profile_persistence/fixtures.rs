//! Shared local HTTP/1.1 fixture server and temp-directory helpers for
//! `profile_persistence` integration tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a unique, clean temporary directory path for a test case.
pub fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "browser_oxide_profile_persist_{label}_{}_{}",
        std::process::id(),
        DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

pub struct RecordedRequest {
    pub path: String,
    pub cookie_header: Option<String>,
}

/// Static route definition: `(content_type, set_cookies, body)`.
#[derive(Clone)]
pub struct RouteResponse {
    pub content_type: String,
    pub set_cookies: Vec<String>,
    pub body: String,
    /// When `true`, `{{COOKIE}}` in `body` is replaced with the request's
    /// incoming `Cookie` header (or empty string if absent).
    pub echo_cookie_placeholder: bool,
}

impl RouteResponse {
    pub fn html(set_cookies: Vec<String>, body: impl Into<String>) -> Self {
        Self {
            content_type: "text/html; charset=utf-8".to_string(),
            set_cookies,
            body: body.into(),
            echo_cookie_placeholder: false,
        }
    }

    pub fn js_echo_cookie(body_template: impl Into<String>) -> Self {
        Self {
            content_type: "application/javascript; charset=utf-8".to_string(),
            set_cookies: Vec::new(),
            body: body_template.into(),
            echo_cookie_placeholder: true,
        }
    }

    pub fn text_echo_cookie(body_template: impl Into<String>) -> Self {
        Self {
            content_type: "text/plain; charset=utf-8".to_string(),
            set_cookies: Vec::new(),
            body: body_template.into(),
            echo_cookie_placeholder: true,
        }
    }
}

/// Spawn a minimal local HTTP/1.1 server that records incoming request paths +
/// `Cookie` headers and serves route-specific responses.
pub async fn spawn_test_server(
    routes: HashMap<String, RouteResponse>,
) -> (String, Arc<Mutex<Vec<RecordedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = recorded.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded_clone.clone();
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 1024];
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
                        break;
                    }
                }
                let req_text = String::from_utf8_lossy(&buf);
                let first_line = req_text.lines().next().unwrap_or("");
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();

                let cookie_header = req_text.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("cookie") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                });

                recorded.lock().unwrap().push(RecordedRequest {
                    path: path.clone(),
                    cookie_header: cookie_header.clone(),
                });

                let route = routes.get(&path).cloned().unwrap_or_else(|| {
                    RouteResponse::html(Vec::new(), "<html><body><h1>Not Found</h1></body></html>")
                });

                let body = if route.echo_cookie_placeholder {
                    route
                        .body
                        .replace("{{COOKIE}}", cookie_header.as_deref().unwrap_or(""))
                } else {
                    route.body
                };

                let mut resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    route.content_type,
                    body.len()
                );
                for sc in route.set_cookies {
                    resp.push_str(&format!("Set-Cookie: {sc}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&body);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    (format!("http://127.0.0.1:{port}"), recorded)
}

/// Spawn [`spawn_test_server`] on a dedicated OS thread with its own tokio
/// runtime. Required for tests that issue synchronous XHR (`op_net_xhr_sync`),
/// which blocks the V8 thread while waiting for the HTTP response and would
/// otherwise starve a server running on the same `current_thread` runtime.
pub fn spawn_threaded_test_server(
    routes: HashMap<String, RouteResponse>,
) -> (String, Arc<Mutex<Vec<RecordedRequest>>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("threaded fixture runtime");
        rt.block_on(async move {
            let res = spawn_test_server(routes).await;
            let _ = tx.send(res);
            // Keep the fixture runtime alive until process exit.
            std::future::pending::<()>().await;
        });
    });
    rx.recv().expect("threaded fixture server startup")
}
