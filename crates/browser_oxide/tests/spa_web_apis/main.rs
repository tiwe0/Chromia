//! Offline SPA Web Platform API tests + local headless Chrome differential
//! parity test (`chrome_spa_core_parity`, `#[ignore]`).

mod core_tests;
mod dom_extras_tests;

use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Spawn a minimal HTTP/1.1 fixture server on a dedicated OS thread so sync
/// script fetches (`op_net_fetch_sync`) never starve a `current_thread` test.
pub(crate) fn spawn_fixture_server(entries: &[(&str, &str)]) -> String {
    let routes: HashMap<String, String> = entries
        .iter()
        .map(|(p, b)| ((*p).to_string(), (*b).to_string()))
        .collect();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let routes = Arc::new(routes);
            let _ = tx.send(format!("http://127.0.0.1:{port}"));
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/");
                    let resp = match routes.get(path) {
                        Some(body) => {
                            let ct = if path.ends_with(".mjs") || path.ends_with(".js") {
                                "application/javascript; charset=utf-8"
                            } else {
                                "text/html; charset=utf-8"
                            };
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });
    rx.recv().expect("fixture server startup")
}

pub(crate) async fn nav_spa(url: &str, wait: Option<&SpaWaitOptions>) -> Page {
    let p = presets::chrome_148_linux();
    let c = HttpClient::new(&p).unwrap();
    Page::navigate_with_client_state_budget_and_wait(
        url,
        p,
        c,
        None,
        1,
        Some(Duration::from_secs(10)),
        wait,
    )
    .await
    .unwrap()
}

pub(crate) fn page_json(page: &mut Page, expr: &str) -> Value {
    let raw = page.evaluate(expr).unwrap();
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn assert_eval_json(html: &str, js: &str, expected: Value) {
    let mut page = Page::from_html(html, None::<browser_oxide::stealth::StealthProfile>)
        .await
        .unwrap();
    assert_eq!(page_json(&mut page, js), expected);
}
