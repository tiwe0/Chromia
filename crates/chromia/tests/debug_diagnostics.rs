//! Offline integration tests for `Page::diagnostics` (`--features debug`).
//!
//! Verifies console log retention (page-load + `evaluate()`, bounded ring
//! buffer, non-destructive snapshots, warm-reuse reset), JS error capture and
//! `[INSTRUMENT]` noise filtering, deduplicated `fetch()`/`XHR` logging,
//! `document.cookie` write capture, DOM/viewport telemetry, bounded layout
//! boxes, and zero enumerable global leakage.

#![cfg(feature = "debug")]

use chromia::Page;
use chromia::js_runtime::state::MAX_CONSOLE_HISTORY;
use chromia::net::HttpClient;
use chromia::page_diagnostics::MAX_LAYOUT_BOXES;
use chromia::stealth::presets;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_local_server(routes: HashMap<String, (&'static str, String)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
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
                let req = String::from_utf8_lossy(&buf);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (ct, body) = routes
                    .get(path)
                    .cloned()
                    .unwrap_or(("text/plain; charset=utf-8", "not found".to_string()));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn diagnostics_captures_console_errors_fetch_cookies_dom_viewport_and_layout() {
    let html = r#"<!doctype html>
<html>
<head>
  <title>Inspector Fixture</title>
  <style>
    #hero { width: 420px; height: 120px; display: block; }
    .card { width: 200px; height: 60px; display: block; }
  </style>
</head>
<body>
  <header id="hero" class="banner top">Welcome Inspector</header>
  <section class="card">Card Body</section>
  <script>
    console.log("boot-log", 1);
    console.warn("boot-warn");
    console.error("boot-err");
    // Trigger document.cookie getter (adds [INSTRUMENT] noise) and setter.
    void document.cookie;
    document.cookie = "dbg_tok=abc123; path=/";
    fetch("/api/ping").then(r => r.text()).catch(() => {});
  </script>
  <script>
    throw new Error("sync-kaboom");
  </script>
  <script>
    Promise.reject("async-kaboom");
  </script>
</body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/".to_string(),
        ("text/html; charset=utf-8", html.to_string()),
    );
    routes.insert(
        "/api/ping".to_string(),
        (
            "application/json; charset=utf-8",
            r#"{"ok":true}"#.to_string(),
        ),
    );
    let base = spawn_local_server(routes).await;

    let profile = presets::chrome_148_ru();
    let expected_w = profile.inner_width as f64;
    let expected_h = profile.inner_height as f64;
    let client = HttpClient::new(&profile).unwrap();

    let mut page = Page::navigate_with_client_state_and_budget(
        &format!("{base}/"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("fixture page should load");

    // Snapshot enumerable window keys BEFORE diagnostics to prove zero leakage.
    let keys_before = page
        .evaluate("JSON.stringify(Object.keys(window).sort())")
        .unwrap();

    // Emit an additional console log via evaluate() to prove post-load retention.
    page.evaluate("console.warn('eval-warn-after-load');")
        .unwrap();

    let snap = page.diagnostics(100);
    let keys_after = page
        .evaluate("JSON.stringify(Object.keys(window).sort())")
        .unwrap();
    assert_eq!(
        keys_before, keys_after,
        "Page::diagnostics must not leak enumerable globals onto window"
    );

    assert_eq!(snap.url, format!("{base}/"));
    assert_eq!(snap.title, "Inspector Fixture");
    assert!(!snap.verdict.is_empty());
    assert!(!snap.is_challenge);

    // Console logs retained from both page load and evaluate(), non-destructively.
    let texts: Vec<&str> = snap.console_logs.iter().map(|c| c.text.as_str()).collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("boot-log") && t.contains('1')),
        "missing load-time console.log: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("boot-warn")),
        "missing load-time console.warn: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("boot-err")),
        "missing load-time console.error: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("eval-warn-after-load")),
        "missing evaluate() console.warn: {texts:?}"
    );
    assert!(snap.console_logs.iter().any(|c| c.level == "log"));
    assert!(snap.console_logs.iter().any(|c| c.level == "warn"));
    assert!(snap.console_logs.iter().any(|c| c.level == "error"));

    // Second call must be non-destructive and must not duplicate entries.
    let snap2 = page.diagnostics(100);
    assert_eq!(snap.console_logs.len(), snap2.console_logs.len());

    // Script errors: real sync throw + rejection captured, `[INSTRUMENT]` filtered out!
    assert!(
        snap.script_errors
            .iter()
            .all(|e| !e.starts_with("[INSTRUMENT]")),
        "internal [INSTRUMENT] probes must be filtered: {:?}",
        snap.script_errors
    );
    assert!(
        snap.script_errors.iter().any(|e| e.contains("sync-kaboom")),
        "missing sync script error: {:?}",
        snap.script_errors
    );
    assert!(
        snap.script_errors
            .iter()
            .any(|e| e.contains("async-kaboom")),
        "missing unhandledrejection error: {:?}",
        snap.script_errors
    );

    // Cookie writes captured.
    assert!(
        snap.cookie_writes
            .iter()
            .any(|c| c.contains("dbg_tok=abc123")),
        "missing cookie write: {:?}",
        snap.cookie_writes
    );

    // Fetch log deduplicated: `/api/ping` should appear once with status 200.
    let ping_entries: Vec<_> = snap
        .fetch_log
        .iter()
        .filter(|f| f.url.ends_with("/api/ping"))
        .collect();
    assert_eq!(
        ping_entries.len(),
        1,
        "fetch_log should deduplicate wrapper + bootstrap entries: {:?}",
        snap.fetch_log
    );
    assert_eq!(ping_entries[0].method, "GET");
    assert_eq!(ping_entries[0].status, Some(200));
    assert_eq!(ping_entries[0].ok, Some(true));
    assert_eq!(ping_entries[0].source.as_deref(), Some("fetch"));

    // DOM stats.
    assert!(snap.dom_stats.element_count >= 7);
    assert_eq!(snap.dom_stats.script_count, 3);
    assert_eq!(snap.dom_stats.iframe_count, 0);
    assert!(snap.dom_stats.html_bytes > 100);
    assert!(snap.dom_stats.text_bytes > 10);

    // Viewport geometry matches profile.
    assert_eq!(snap.viewport.inner_width, expected_w);
    assert_eq!(snap.viewport.inner_height, expected_h);
    assert_eq!(snap.viewport.client_width, expected_w);
    assert_eq!(snap.viewport.client_height, expected_h);
    assert!(snap.viewport.screen_width > 0);
    assert!(snap.viewport.screen_height > 0);
    assert!(snap.viewport.device_pixel_ratio >= 1.0);

    // Layout boxes skip <head>/<script>/<style> and include #hero with expected size.
    assert!(
        snap.layout_boxes.iter().all(|b| !matches!(
            b.tag.as_str(),
            "head" | "script" | "style" | "meta" | "link"
        )),
        "non-visual tags must be excluded from layout_boxes"
    );
    let hero = snap
        .layout_boxes
        .iter()
        .find(|b| b.id == "hero")
        .expect("#hero box should be present");
    assert_eq!(hero.tag, "header");
    assert_eq!(hero.class_name, "banner top");
    assert_eq!(hero.text_preview, "Welcome Inspector");
    assert!(
        (hero.width - 420.0).abs() < 1.0,
        "hero width={}",
        hero.width
    );
    assert!(
        (hero.height - 120.0).abs() < 1.0,
        "hero height={}",
        hero.height
    );

    // JSON round-trip check for DiagnosticsSnapshot.
    let serialized = serde_json::to_string(&snap).expect("serialize snapshot");
    let round_tripped: chromia::DiagnosticsSnapshot =
        serde_json::from_str(&serialized).expect("deserialize snapshot");
    assert_eq!(round_tripped.title, snap.title);
    assert_eq!(round_tripped.console_logs.len(), snap.console_logs.len());
}

/// Errors that the event loop meets do not stop it, but they are not lost.
#[tokio::test]
async fn diagnostics_has_the_errors_of_timers_and_callbacks() {
    let html = "<title>t</title><script>
        setTimeout(() => { throw new Error('from a timer') });
        Promise.resolve().then(() => { throw new Error('from a callback') });
        setTimeout(() => { throw new Error('from a late timer') }, 50);
    </script>";
    let mut page = Page::from_html(html, None).await.unwrap();
    let wait = Duration::from_secs(5);
    page.event_loop().run_until_idle(wait).await.unwrap();
    let errors = page.diagnostics(0).script_errors.join("\n");
    for source in ["a timer", "a callback", "a late timer"] {
        assert!(errors.contains(&format!("from {source}")), "{errors}");
    }
}

#[tokio::test]
async fn diagnostics_enforces_console_and_layout_box_caps_and_resets_on_reuse() {
    let mut body = String::from(
        "<!doctype html><html><head><title>Caps</title><style>div{width:20px;height:10px;display:block;}</style></head><body>",
    );
    for i in 0..550 {
        body.push_str(&format!("<div id='b{i}'>x</div>"));
    }
    body.push_str("<script>for (let i = 0; i < 650; i++) console.log('line-' + i);</script>");
    body.push_str("</body></html>");

    let mut page = Page::from_html_with_url(&body, "https://example.com/caps", None)
        .await
        .expect("page should parse");

    let snap = page.diagnostics(10_000);
    assert_eq!(
        snap.console_logs.len(),
        MAX_CONSOLE_HISTORY,
        "console_history must be capped at MAX_CONSOLE_HISTORY"
    );
    // FIFO eviction keeps the newest entries (line-150 .. line-649).
    assert!(
        snap.console_logs
            .first()
            .unwrap()
            .text
            .ends_with("line-150"),
        "unexpected first retained log: {:?}",
        snap.console_logs.first()
    );
    assert!(
        snap.console_logs.last().unwrap().text.ends_with("line-649"),
        "unexpected last retained log: {:?}",
        snap.console_logs.last()
    );

    assert_eq!(
        snap.layout_boxes.len(),
        MAX_LAYOUT_BOXES,
        "layout_boxes must be hard-capped at MAX_LAYOUT_BOXES"
    );

    // Explicit smaller caller cap is honored (including 0).
    assert_eq!(page.diagnostics(12).layout_boxes.len(), 12);
    assert_eq!(page.diagnostics(0).layout_boxes.len(), 0);

    // Warm reset clears debug history so prior page logs never leak.
    page.reset_for_reuse();
    let after_reset = page.diagnostics(10);
    assert!(
        after_reset.console_logs.is_empty(),
        "reset_for_reuse must clear retained console logs"
    );
    assert!(
        after_reset.script_errors.is_empty(),
        "reset_for_reuse must clear retained script errors"
    );
}
