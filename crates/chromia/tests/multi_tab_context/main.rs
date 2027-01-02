//! End-to-end integration tests for Tier B Multi-Tab `InstanceManager` &
//! `TabHandle` (`SharedBrowserContext`):
//! 1. Tab lifecycle, active-tab routing, `max_tabs` cap, `TabNotFound`, and
//!    backward-compatible auto-recreation on legacy `navigate()`.
//! 2. Shared cookies (`Set-Cookie` + `document.cookie`), live cross-tab
//!    `localStorage` + `StorageEvent`, per-tab `sessionStorage` isolation, and
//!    live shared `IndexedDB`.
//! 3. Cross-tab `BroadcastChannel`, `window.open()` + buffered bidirectional
//!    `opener.postMessage()` (`event.source` identity) + `window.close()`,
//!    `noopener`, and `max_tabs` enforcement inside JS `window.open()`.
//! 4. Unified multi-tab persistence (`export_state`, `import_state`,
//!    `save_state`, `destroy_instance(..., true)`, and `FsProfileStore` reload).
//! 5. Tabs that load modules while commands arrive.

#[path = "../common/mod.rs"]
mod common;
mod lifecycle_storage;
mod messaging_persistence;
mod side_by_side;

use std::sync::Arc;
use std::time::Duration;

use chromia::host::InstanceManager;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Minimal HTTP/1.1 response produced by [`spawn_http_server`].
pub(crate) struct MockResp {
    pub(crate) status: u16,
    pub(crate) set_cookie: Option<String>,
    pub(crate) html: String,
}

impl MockResp {
    pub(crate) fn html(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            set_cookie: None,
            html: body.into(),
        }
    }

    pub(crate) fn html_with_cookie(body: impl Into<String>, set_cookie: impl Into<String>) -> Self {
        Self {
            status: 200,
            set_cookie: Some(set_cookie.into()),
            html: body.into(),
        }
    }
}

/// Spawn a lightweight local HTTP/1.1 mock server on `127.0.0.1:0`.
/// The handler receives `(request_path, cookie_header_value)` and returns [`MockResp`].
pub(crate) async fn spawn_http_server<F>(handler: F) -> (u16, tokio::task::JoinHandle<()>)
where
    F: Fn(&str, &str) -> MockResp + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let handler = Arc::new(handler);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut total = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut buf[total..]).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") || total == buf.len() {
                        break;
                    }
                }
                let raw = String::from_utf8_lossy(&buf[..total]);
                let mut lines = raw.lines();
                let req_line = lines.next().unwrap_or("");
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let mut cookie_hdr = String::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("cookie")
                    {
                        cookie_hdr = v.trim().to_string();
                    }
                }
                let resp = h(path, &cookie_hdr);
                let reason = if resp.status == 200 {
                    "OK"
                } else {
                    "Not Found"
                };
                let cookie_line = resp
                    .set_cookie
                    .map(|c| format!("Set-Cookie: {c}\r\n"))
                    .unwrap_or_default();
                let payload = format!(
                    "HTTP/1.1 {} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n{cookie_line}Connection: close\r\n\r\n{}",
                    resp.status,
                    resp.html.len(),
                    resp.html
                );
                let _ = stream.write_all(payload.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (port, handle)
}

pub(crate) async fn poll_eval_eq(
    manager: &InstanceManager,
    inst_id: &str,
    tab_id: &str,
    js: &str,
    expected: &str,
    timeout: Duration,
) -> String {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = String::new();
    while tokio::time::Instant::now() < deadline {
        match manager.tab_evaluate(inst_id, tab_id, js).await {
            Ok(v) if v == expected => return v,
            Ok(v) => last = v,
            Err(e) => last = format!("ERR:{e}"),
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    last
}

pub(crate) async fn poll_tab_count(
    manager: &InstanceManager,
    inst_id: &str,
    expected: usize,
    timeout: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = 0;
    while tokio::time::Instant::now() < deadline {
        if let Ok(tabs) = manager.list_tabs(inst_id).await {
            last = tabs.len();
            if last == expected {
                return last;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    last
}
