//! Offline unit & integration tests for Track N3:
//! 1. Chunk-boundary-invariant streaming `<head>` preload scanner (`HtmlPreloadScanner`)
//!    across 1-byte, 2-byte, 3-byte (mid-UTF-8), 7-byte, and random splits, covering
//!    comments, `<template>`, `<noscript>`, `<script>`, `<style>`, `<title>`, `<textarea>`,
//!    `<xmp>`, `<iframe>`, `<base href>`, entities, and duplicate attributes.
//! 2. Strict `<head>`-complete CSP barrier via `StreamingPreloadController` (meta CSP
//!    before OR after `<link>`/`<script>` in `<head>` is never bypassed).
//! 3. Zero duplicate wire fetches end-to-end when `StreamingPreloadController` warms
//!    `SubresourceCache` + `module_loader::prefetch` ahead of `Page::navigate`.
//! 4. Single-pass HTML parse CSP parity on both cold and warm navigations after
//!    merging `csp_parse_html` into the primary DOM parse.

use chromia::net::{HttpClient, SubresourceCache};
use chromia::stealth::presets::chrome_160_macos;
use chromia::stylesheet_collector::StreamingPreloadController;
use chromia::stylesheet_collector::html_preload_scanner::{
    HtmlPreloadScanner, ScannedResourceKind,
};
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
    hits: Arc<AtomicUsize>,
}

fn route(
    ct: &'static str,
    body: impl Into<String>,
    headers: Vec<(&'static str, &'static str)>,
) -> (MockRoute, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    (
        MockRoute {
            content_type: ct,
            headers,
            body: body.into(),
            hits: Arc::clone(&hits),
        },
        hits,
    )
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
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), handle)
}

fn scan_with_chunks(doc_url: &str, html: &str, chunk_sizes: &[usize]) -> HtmlPreloadScanner {
    let mut scanner = HtmlPreloadScanner::new(doc_url);
    let bytes = html.as_bytes();
    let mut pos = 0usize;
    let mut idx = 0usize;
    while pos < bytes.len() {
        let step = chunk_sizes[idx % chunk_sizes.len()].max(1);
        let end = (pos + step).min(bytes.len());
        scanner.push_bytes(&bytes[pos..end]);
        pos = end;
        idx += 1;
    }
    scanner.finish();
    scanner
}

#[test]
fn chunk_split_invariance_across_utf8_comments_inert_containers_and_entities() {
    let doc_url = "https://site.example.test/dir/page.html";
    let html = concat!(
        "<!DOCTYPE html><?xml version=\"1.0\"?><html><head>",
        "<!-- <link rel=\"stylesheet\" href=\"/comment.css\"> -->",
        "<!--><!---><!-- edge --!>",
        "<link rel=\"preconnect\" href=\"https://api.example.test\">",
        "<title><link rel=\"stylesheet\" href=\"/in-title.css\"></title>",
        "<style>/* <link rel=\"stylesheet\" href=\"/in-style.css\"> */</style>",
        "<script>var s = \"<link rel='stylesheet' href='/in-script.css'></scriptfoo\";</script>",
        "<template><div><link rel=\"stylesheet\" href=\"/in-tpl.css\">",
        "<template><script src=\"/nested-tpl.js\"></script></template></div></template>",
        "<noscript><!-- unclosed <link rel=\"stylesheet\" href=\"/in-nojs.css\">",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\"></noscript>",
        "<link rel=\"stylesheet\" href=\"/pre-base.css\" nonce=\"n0\">",
        "<base target=\"_blank\">",
        "<base href=\"https://cdn.example.test/app/\">",
        "<base href=\"https://ignored.example.test/\">",
        "<link rel=\"stylesheet\"href=\"css/日本語.css?a=1&amp;b=2\" href=\"css/dup-ignored.css\">",
        "<link rel=\"modulepreload\" href=mod/entry.mjs nonce='m1'>",
        "<link rel=\"preload\" as=\"script\" href=\"bundle.js\">",
        "<link rel=\"preload\" as=\"style\" href=\"theme.css\">",
        "<link rel=\"preload\" as=\"image\" href=\"hero.png\">",
        "<link rel=\"alternate stylesheet\" href=\"alt.css\">",
        "<script nomodule src=\"legacy.js\"></script>",
        "<script type=\"application/json\" src=\"data.json\"></script>",
        "<script src=\"data:text/javascript,window.x=1\"></script>",
        "<script src=\"app.js\" nonce=\"s1\"></script>",
        "<script type=\"module\" src=\"esm.mjs\"></script>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'\">",
        "</head><body>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\">",
        "<textarea><script src=\"in-textarea.js\"></script></textarea>",
        "<xmp><script src=\"in-xmp.js\"></script></xmp>",
        "<iframe><script src=\"in-iframe.js\"></script></iframe>",
        "<script src=\"body.js\"></script>",
        "</body></html>"
    );

    let baseline = scan_with_chunks(doc_url, html, &[html.len()]);
    assert!(baseline.head_ended());
    assert_eq!(baseline.base_url(), "https://cdn.example.test/app/");
    assert_eq!(
        baseline.meta_csp_policies(),
        &["default-src 'self'".to_string()]
    );

    let summary: Vec<(ScannedResourceKind, Option<&str>, Option<&str>, bool)> = baseline
        .resources()
        .iter()
        .map(|r| {
            (
                r.kind,
                r.resolved_url.as_deref(),
                r.nonce.as_deref(),
                r.in_head,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                ScannedResourceKind::Preconnect,
                Some("https://api.example.test/"),
                None,
                true,
            ),
            (
                ScannedResourceKind::Stylesheet,
                Some("https://site.example.test/pre-base.css"),
                Some("n0"),
                true,
            ),
            (
                ScannedResourceKind::Stylesheet,
                Some("https://cdn.example.test/app/css/%E6%97%A5%E6%9C%AC%E8%AA%9E.css?a=1&b=2"),
                None,
                true,
            ),
            (
                ScannedResourceKind::ModulePreload,
                Some("https://cdn.example.test/app/mod/entry.mjs"),
                Some("m1"),
                true,
            ),
            (
                ScannedResourceKind::PreloadScript,
                Some("https://cdn.example.test/app/bundle.js"),
                None,
                true,
            ),
            (
                ScannedResourceKind::PreloadStyle,
                Some("https://cdn.example.test/app/theme.css"),
                None,
                true,
            ),
            (
                ScannedResourceKind::ClassicScript,
                Some("https://cdn.example.test/app/app.js"),
                Some("s1"),
                true,
            ),
            (
                ScannedResourceKind::ModuleScript,
                Some("https://cdn.example.test/app/esm.mjs"),
                None,
                true,
            ),
            (
                ScannedResourceKind::ClassicScript,
                Some("https://cdn.example.test/app/body.js"),
                None,
                false,
            ),
        ]
    );

    // Pseudo-random deterministic chunk sizes (1..19 bytes)
    let mut seed = 0x5EED_CAFE_u64;
    let rand_sizes: Vec<usize> = (0..64)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) as usize % 19) + 1
        })
        .collect();

    for pattern in [&[1][..], &[2][..], &[3][..], &[7][..], &rand_sizes[..]] {
        let split = scan_with_chunks(doc_url, html, pattern);
        assert_eq!(split.resources(), baseline.resources());
        assert_eq!(split.meta_csp_policies(), baseline.meta_csp_policies());
        assert_eq!(split.base_url(), baseline.base_url());
        assert_eq!(split.head_ended(), baseline.head_ended());
    }
}

#[test]
fn strict_head_csp_barrier_holds_resources_until_head_close_or_implicit_body() {
    let mut s = HtmlPreloadScanner::new("https://example.test/");
    s.push_str("<head><link rel=\"stylesheet\" href=\"/early.css\">");
    assert!(!s.head_ended());
    assert!(s.take_post_head_resources().is_empty());

    s.push_str("<meta http-equiv=\"Content-Security-Policy\" content=\"style-src 'none'\">");
    assert!(!s.head_ended());
    assert!(s.take_post_head_resources().is_empty());

    // Implicit body tag closes <head> even without explicit </head> or <body>
    s.push_str("<div id=\"app\"></div>");
    assert!(s.head_ended());
    assert_eq!(s.meta_csp_policies(), &["style-src 'none'".to_string()]);
    let drained = s.take_post_head_resources();
    assert_eq!(drained.len(), 1);
    assert_eq!(
        drained[0].resolved_url.as_deref(),
        Some("https://example.test/early.css")
    );
    assert!(s.take_post_head_resources().is_empty());
}

#[tokio::test]
async fn streaming_controller_enforces_meta_csp_before_and_after_links() {
    let cache_hdr = vec![("Cache-Control", "public, max-age=3600")];
    let mut routes = HashMap::new();
    let (r_bad_css, bad_css_hits) = route("text/css", "body{color:red}", cache_hdr.clone());
    let (r_bad_js, bad_js_hits) =
        route("application/javascript", "window.__x=1;", cache_hdr.clone());
    let (r_bad_mjs, bad_mjs_hits) = route(
        "application/javascript",
        "export const BAD = 1;",
        cache_hdr.clone(),
    );
    let (r_ok_css, ok_css_hits) = route("text/css", "#box { width: 222px; }", cache_hdr.clone());
    let (r_ok_js, ok_js_hits) = route(
        "application/javascript",
        "window.__initRan = true;",
        cache_hdr.clone(),
    );
    let (r_ok_mjs, ok_mjs_hits) = route(
        "application/javascript",
        "export const VAL = 42;",
        cache_hdr.clone(),
    );

    let head_part1 = concat!(
        "<!doctype html><html><head><title>Preload CSP Barrier</title>",
        "<link rel=\"stylesheet\" href=\"/disallowed-before.css\">",
        "<script src=\"/disallowed-before.js\"></script>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"style-src 'nonce-ok'; script-src 'nonce-ok'\">",
        "<link rel=\"stylesheet\" href=\"/allowed.css\" nonce=\"ok\">",
        "<link rel=\"modulepreload\" href=\"/disallowed-after.mjs\">",
        "<link rel=\"modulepreload\" href=\"/allowed.mjs\" nonce=\"ok\">",
        "<script src=\"/allowed.js\" nonce=\"ok\"></script>"
    );
    let head_part2 = "</head><body><div id=\"box\">Fixture</div></body></html>";

    routes.insert("/disallowed-before.css".into(), r_bad_css);
    routes.insert("/disallowed-before.js".into(), r_bad_js);
    routes.insert("/disallowed-after.mjs".into(), r_bad_mjs);
    routes.insert("/allowed.css".into(), r_ok_css);
    routes.insert("/allowed.js".into(), r_ok_js);
    routes.insert("/allowed.mjs".into(), r_ok_mjs);

    let (base, server) = start_server(routes).await;
    let doc_url = format!("{base}/");
    let profile = chrome_160_macos();
    let cache = Arc::new(SubresourceCache::new());
    let client = HttpClient::new_isolated(&profile, None)
        .expect("client")
        .with_subresource_cache(cache);

    let mut ctrl = StreamingPreloadController::new(
        &doc_url,
        client,
        profile,
        vec![],
        vec![],
        true,
        Duration::from_secs(5),
    );
    // Strict <head>-complete barrier: 0 fetches dispatched before `</head>`.
    ctrl.on_html_chunk(head_part1.as_bytes());
    assert_eq!(ctrl.dispatched_url_count(), 0);

    // Once `</head>` arrives, complete CSP (including <meta> AFTER earlier tags) applies.
    ctrl.on_html_chunk(head_part2.as_bytes());
    ctrl.finish();
    ctrl.join_inflight(Duration::from_secs(5)).await;

    assert_eq!(
        bad_css_hits.load(Ordering::SeqCst),
        0,
        "meta CSP after <link> must block earlier disallowed stylesheet"
    );
    assert_eq!(
        bad_js_hits.load(Ordering::SeqCst),
        0,
        "meta CSP after <script> must block earlier disallowed script"
    );
    assert_eq!(
        bad_mjs_hits.load(Ordering::SeqCst),
        0,
        "meta CSP must block disallowed modulepreload after <meta>"
    );
    assert_eq!(ok_css_hits.load(Ordering::SeqCst), 1);
    assert_eq!(ok_js_hits.load(Ordering::SeqCst), 1);
    assert_eq!(ok_mjs_hits.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn streaming_controller_warms_caches_with_zero_duplicate_wire_fetches() {
    let cache_hdr = vec![("Cache-Control", "public, max-age=3600")];
    let mut routes = HashMap::new();
    let (r_css, css_hits) = route("text/css", "#box { width: 222px; }", cache_hdr.clone());
    let (r_js, js_hits) = route(
        "application/javascript",
        "window.__initRan = true;",
        cache_hdr.clone(),
    );
    let (r_mod, mod_hits) = route(
        "application/javascript",
        "export const VAL = 42;",
        cache_hdr.clone(),
    );

    let head_part1 = concat!(
        "<!doctype html><html><head><title>Preload Fixture</title>",
        "<link rel=\"stylesheet\" href=\"/app.css\">",
        "<link rel=\"modulepreload\" href=\"/dep.mjs\">",
        "<script src=\"/init.js\"></script>"
    );
    let head_part2_and_body = concat!(
        "</head><body><div id=\"box\">Fixture content</div>",
        "<script type=\"module\">",
        "import { VAL } from '/dep.mjs'; window.__modVal = VAL;",
        "</script></body></html>"
    );
    let full_html = format!("{head_part1}{head_part2_and_body}");
    let (r_doc, _) = route("text/html; charset=utf-8", full_html, vec![]);

    routes.insert("/app.css".into(), r_css);
    routes.insert("/init.js".into(), r_js);
    routes.insert("/dep.mjs".into(), r_mod);
    routes.insert("/".into(), r_doc);

    let (base, server) = start_server(routes).await;
    let doc_url = format!("{base}/");
    let profile = chrome_160_macos();
    let cache = Arc::new(SubresourceCache::new());
    let client = HttpClient::new_isolated(&profile, None)
        .expect("client")
        .with_subresource_cache(cache);

    let mut ctrl = StreamingPreloadController::new(
        &doc_url,
        client.clone(),
        profile.clone(),
        vec![],
        vec![],
        true,
        Duration::from_secs(5),
    );
    ctrl.on_html_chunk(head_part1.as_bytes());
    assert_eq!(ctrl.dispatched_url_count(), 0);

    ctrl.on_html_chunk(head_part2_and_body.as_bytes());
    ctrl.finish();
    ctrl.join_inflight(Duration::from_secs(5)).await;

    assert_eq!(css_hits.load(Ordering::SeqCst), 1);
    assert_eq!(js_hits.load(Ordering::SeqCst), 1);
    assert_eq!(mod_hits.load(Ordering::SeqCst), 1);

    // Navigate the full Page on the same HttpClient: every subresource must hit
    // SubresourceCache / module_loader::prefetch with ZERO duplicate wire fetches.
    let wait = SpaWaitOptions {
        wait_for_function: Some("window.__modVal === 42 && window.__initRan === true".into()),
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &doc_url,
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("navigate");

    assert_eq!(page.evaluate("String(window.__modVal)").unwrap(), "42");
    assert_eq!(page.evaluate("String(window.__initRan)").unwrap(), "true");
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('box')).width")
            .unwrap(),
        "222px"
    );
    assert_eq!(
        css_hits.load(Ordering::SeqCst),
        1,
        "stylesheet must not be fetched twice"
    );
    assert_eq!(
        js_hits.load(Ordering::SeqCst),
        1,
        "classic script must not be fetched twice"
    );
    assert_eq!(
        mod_hits.load(Ordering::SeqCst),
        1,
        "modulepreload must not be fetched twice"
    );

    server.abort();
}

#[tokio::test]
async fn single_pass_html_parse_enforces_meta_csp_on_cold_and_warm_navigation() {
    let mut routes = HashMap::new();
    let (r_deny1, deny1_hits) = route("application/javascript", "window.__bad1 = true;", vec![]);
    let (r_ok1, ok1_hits) = route("application/javascript", "window.__p1 = 'ok';", vec![]);
    let (r_deny2, deny2_hits) = route("application/javascript", "window.__bad2 = true;", vec![]);
    let (r_ok2, ok2_hits) = route("application/javascript", "window.__p2 = 'ok';", vec![]);

    let html1 = concat!(
        "<!doctype html><html><head><title>Page One</title>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'nonce-p1'\">",
        "<script src=\"/disallowed-1.js\"></script>",
        "<script src=\"/allowed-1.js\" nonce=\"p1\"></script>",
        "</head><body><main>Single pass cold navigation fixture</main></body></html>"
    );
    let html2 = concat!(
        "<!doctype html><html><head><title>Page Two</title>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'nonce-p2'\">",
        "<script src=\"/disallowed-2.js\"></script>",
        "<script src=\"/allowed-2.js\" nonce=\"p2\"></script>",
        "</head><body><main>Single pass warm navigation fixture</main></body></html>"
    );

    let (r_doc1, _) = route("text/html; charset=utf-8", html1, vec![]);
    let (r_doc2, _) = route("text/html; charset=utf-8", html2, vec![]);
    routes.insert("/disallowed-1.js".into(), r_deny1);
    routes.insert("/allowed-1.js".into(), r_ok1);
    routes.insert("/disallowed-2.js".into(), r_deny2);
    routes.insert("/allowed-2.js".into(), r_ok2);
    routes.insert("/page1".into(), r_doc1);
    routes.insert("/page2".into(), r_doc2);

    let (base, server) = start_server(routes).await;
    let profile = chrome_160_macos();
    let client = HttpClient::new_isolated(&profile, None).expect("client");

    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/page1"),
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
        None,
    )
    .await
    .expect("cold navigate");

    assert_eq!(deny1_hits.load(Ordering::SeqCst), 0);
    assert_eq!(ok1_hits.load(Ordering::SeqCst), 1);
    assert_eq!(page.evaluate("String(window.__p1)").unwrap(), "ok");
    assert_eq!(
        page.evaluate("String(typeof window.__bad1)").unwrap(),
        "undefined"
    );

    page.navigate_warm(&format!("{base}/page2"))
        .await
        .expect("warm navigate");

    assert_eq!(deny2_hits.load(Ordering::SeqCst), 0);
    assert_eq!(ok2_hits.load(Ordering::SeqCst), 1);
    assert_eq!(page.evaluate("String(window.__p2)").unwrap(), "ok");
    assert_eq!(
        page.evaluate("String(typeof window.__bad2)").unwrap(),
        "undefined"
    );

    server.abort();
}
