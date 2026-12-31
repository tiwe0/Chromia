//! Offline integration tests for P0 navigation waterfall optimizations:
//! 1. `execute_build_scripts` microtask draining does NOT sleep 50 ms per
//!    inline `<script>` when an async `fetch()` is in flight.
//! 2. `<link rel="modulepreload">` overlaps slow CSS and serves ES module
//!    imports from the per-client prefetch cache with zero duplicate fetches.
//! 3. `<link rel="preload" as="script"|"style">` warms `SubresourceCache` and
//!    strictly honors document CSP (`script-src-elem` / `style-src-elem`).

use chromia::net::{HttpClient, SubresourceCache};
use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, SpaWaitOptions};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct MockRoute {
    content_type: &'static str,
    headers: Vec<(&'static str, &'static str)>,
    body: String,
    delay: Duration,
    hits: Arc<AtomicUsize>,
}

fn route(
    ct: &'static str,
    body: impl Into<String>,
    delay_ms: u64,
    headers: Vec<(&'static str, &'static str)>,
) -> (MockRoute, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let r = MockRoute {
        content_type: ct,
        headers,
        body: body.into(),
        delay: Duration::from_millis(delay_ms),
        hits: Arc::clone(&hits),
    };
    (r, hits)
}

async fn start_server(routes: HashMap<String, MockRoute>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let routes = Arc::new(routes);
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let path = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                if let Some(r) = routes.get(&path) {
                    r.hits.fetch_add(1, Ordering::SeqCst);
                    if !r.delay.is_zero() {
                        tokio::time::sleep(r.delay).await;
                    }
                    let mut hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        r.content_type,
                        r.body.len()
                    );
                    for (k, v) in &r.headers {
                        hdr.push_str(&format!("{k}: {v}\r\n"));
                    }
                    hdr.push_str("\r\n");
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(r.body.as_bytes()).await;
                } else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn inline_scripts_do_not_stall_on_inflight_fetch_and_run_microtasks_in_order() {
    let mut routes = HashMap::new();
    let (r_api, _slow_hits) = route("application/json", r#"{"ok":true}"#, 450, vec![]);
    routes.insert("/slow-api".to_string(), r_api);

    let mut html = String::from(
        "<!doctype html><html><head></head><body>\
         <script>window.__t0 = Date.now(); window.__order = []; window.__slow = fetch('/slow-api'); \
         Promise.resolve().then(() => window.__order.push('m0')); window.__order.push('s0');</script>",
    );
    for i in 1..=15 {
        html.push_str(&format!(
            "<script>window.__order.push('s{i}'); Promise.resolve().then(() => window.__order.push('m{i}'));</script>"
        ));
    }
    html.push_str(
        "<script>window.__inlineElapsedMs = Date.now() - window.__t0;</script></body></html>",
    );
    let (r_doc, _) = route("text/html; charset=utf-8", html, 0, vec![]);
    routes.insert("/".to_string(), r_doc);

    let (base, server) = start_server(routes).await;
    let profile = chrome_160_macos();
    let client = HttpClient::new_isolated(&profile, None).expect("client");
    let wait = SpaWaitOptions {
        wait_for_function: Some("typeof window.__inlineElapsedMs === 'number'".to_string()),
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/"),
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("navigate");

    let elapsed_ms: f64 = page
        .evaluate("String(window.__inlineElapsedMs)")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        elapsed_ms < 250.0,
        "16 inline scripts must NOT stall 50ms each on inflight fetch, got {elapsed_ms}ms"
    );
    assert_eq!(
        page.evaluate("window.__order.slice(0, 8).join(',')")
            .unwrap(),
        "s0,m0,s1,m1,s2,m2,s3,m3"
    );
    assert_eq!(
        page.evaluate("String(window.__order.length)").unwrap(),
        "32"
    );
    server.abort();
}

#[tokio::test]
async fn modulepreload_overlaps_slow_css_with_zero_duplicate_fetch() {
    let mut routes = HashMap::new();
    let (r_css, css_hits) = route("text/css", "#out { width: 222px; }", 250, vec![]);
    let (r_dep, dep_hits) = route("text/javascript", "export const MAGIC = 777;", 100, vec![]);
    let (r_doc, _) = route(
        "text/html; charset=utf-8",
        concat!(
            "<!doctype html><html><head>",
            "<link rel=\"stylesheet\" href=\"/slow.css\">",
            "<link rel=\"modulepreload\" href=\"/dep.mjs\">",
            "</head><body><div id=\"out\">init</div>",
            "<script type=\"module\">",
            "import { MAGIC } from '/dep.mjs';",
            "document.getElementById('out').textContent = String(MAGIC);",
            "</script></body></html>"
        ),
        0,
        vec![],
    );
    routes.insert("/slow.css".to_string(), r_css);
    routes.insert("/dep.mjs".to_string(), r_dep);
    routes.insert("/page".to_string(), r_doc);

    let (base, server) = start_server(routes).await;
    let profile = chrome_160_macos();
    let client = HttpClient::new_isolated(&profile, None).expect("client");
    let wait = SpaWaitOptions {
        wait_for_function: Some("document.getElementById('out').textContent === '777'".to_string()),
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/page"),
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("navigate");

    assert_eq!(page.text_of("#out").as_deref(), Some("777"));
    assert_eq!(css_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        dep_hits.load(Ordering::SeqCst),
        1,
        "modulepreload must coalesce with BrowserModuleLoader::load (1 HTTP request)"
    );
    server.abort();
}

#[tokio::test]
async fn preload_hints_warm_subresource_cache_and_honor_csp() {
    let mut routes = HashMap::new();
    let cc = vec![("Cache-Control", "public, max-age=3600")];
    let (r_ok, allowed_js_hits) = route("text/javascript", "window.__ok = 1;", 0, cc.clone());
    let (r_blk, disallowed_mjs_hits) =
        route("text/javascript", "export const x = 1;", 0, cc.clone());
    let (r_css, theme_css_hits) = route("text/css", "body { margin: 0; }", 0, cc);
    let (r_doc, _) = route(
        "text/html; charset=utf-8",
        concat!(
            "<!doctype html><html><head><title>Preload Hint Fixture</title>",
            "<link rel=\"preload\" as=\"script\" href=\"/allowed.js\" nonce=\"ok\">",
            "<link rel=\"modulepreload\" href=\"/disallowed.mjs\">",
            "<link rel=\"preload\" as=\"style\" href=\"/theme.css\">",
            "</head><body><div id=\"app\"><h1>Preload Hint Fixture</h1>",
            "<p>Normal local document body content for testing resource hint preloading and CSP policy enforcement.</p>",
            "</div></body></html>"
        ),
        0,
        vec![(
            "Content-Security-Policy",
            "script-src 'nonce-ok'; style-src 'self'",
        )],
    );
    routes.insert("/allowed.js".to_string(), r_ok);
    routes.insert("/disallowed.mjs".to_string(), r_blk);
    routes.insert("/theme.css".to_string(), r_css);
    routes.insert("/csp".to_string(), r_doc);

    let (base, server) = start_server(routes).await;
    let profile = chrome_160_macos();
    let cache = Arc::new(SubresourceCache::new());
    let client = HttpClient::new_isolated(&profile, None)
        .expect("client")
        .with_subresource_cache(Arc::clone(&cache));

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#app h1".to_string()),
        ..Default::default()
    };
    let _page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/csp"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("navigate csp");

    for _ in 0..40 {
        if cache.stats().entries >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    assert_eq!(disallowed_mjs_hits.load(Ordering::SeqCst), 0);
    assert_eq!(allowed_js_hits.load(Ordering::SeqCst), 1);
    assert_eq!(theme_css_hits.load(Ordering::SeqCst), 1);
    assert!(
        cache.stats().entries >= 2,
        "preload hints must populate SubresourceCache, got {:?}",
        cache.stats()
    );
    server.abort();
}
