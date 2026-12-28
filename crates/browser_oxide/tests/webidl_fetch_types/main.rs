//! Hermetic integration tests for native V8 WHATWG Fetch WebIDL interfaces:
//! `Headers`, `FormData`, `Request`, `Response`, and `fetch()` integration.

mod fetch_types_tests;
mod headers_form_tests;
mod stream_and_gc_tests;

use browser_oxide::stealth::presets;
use browser_oxide::Page;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) async fn eval_async_json(html_url: &str, body_js: &str) -> serde_json::Value {
    let html = format!(
        r#"<!doctype html><html><body><pre id="out"></pre><script>
        (async () => {{
            try {{
                const res = await (async () => {{ {body_js} }})();
                document.getElementById('out').textContent = JSON.stringify({{ ok: true, res }});
            }} catch (err) {{
                document.getElementById('out').textContent = JSON.stringify({{
                    ok: false,
                    name: err && err.name,
                    message: String(err && err.message || err),
                }});
            }}
        }})();
        </script></body></html>"#
    );
    let mut page = Page::from_html_with_url(&html, html_url, Some(presets::chrome_148_linux()))
        .await
        .expect("page builds");
    let raw = page.text_of("#out").expect("#out populated");
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON {raw:?}: {e}"));
    assert_eq!(parsed["ok"], true, "JS test threw: {parsed}");
    parsed["res"].clone()
}

/// Spawn a local HTTP/1.1 echo server that returns the received method, path,
/// headers, and UTF-8 body as JSON (plus `X-Server-Echo`).
pub(crate) async fn spawn_echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 1024];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = sock.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head_str = String::from_utf8_lossy(&buf[..pos]);
                            for line in head_str.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(he) = header_end {
                        if buf.len() >= he + content_len {
                            break;
                        }
                    }
                }
                let he = header_end.unwrap_or(buf.len());
                let head_str = String::from_utf8_lossy(&buf[..he]);
                let mut lines = head_str.lines();
                let req_line = lines.next().unwrap_or_default();
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET").to_string();
                let path = parts.next().unwrap_or("/").to_string();
                let mut req_headers = serde_json::Map::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        req_headers.insert(
                            k.trim().to_ascii_lowercase(),
                            serde_json::Value::String(v.trim().to_string()),
                        );
                    }
                }
                let body_str = String::from_utf8_lossy(&buf[he..]).into_owned();
                let json_body = serde_json::json!({
                    "method": method,
                    "path": path,
                    "headers": req_headers,
                    "body": body_str,
                })
                .to_string();

                let resp = format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: application/json\r\n\
                     X-Server-Echo: yes\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{}",
                    json_body.len(),
                    json_body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    port
}
