//! Offline integration tests for Track N4:
//! 1. Profile-scoped TLS session ticket cache isolation, single-use pop & LRU eviction
//! 2. Live HTTP chunk-streaming preload (overlap with slow body, gzip streaming,
//!    exact 1 wire hit, `<meta>` CSP barrier, `302` redirect isolation, Wave 1 controller,
//!    nonce-authenticated stylesheet fallback CSP, and modulepreload + module script coalescing)

mod mock_server;

use chromia::net::proxy::ProxyConfig;
use chromia::net::tls::session_cache::{
    DEFAULT_MAX_KEYS, MAX_TICKETS_PER_KEY, TlsSessionCache, TlsSessionKey, proxy_signature,
};
use chromia::net::{HttpClient, SubresourceCache, streaming_html};
use chromia::stealth::presets;
use mock_server::{MockServerOpts, nav_isolated, spawn_chunked_server};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn tls_ticket_cache_isolated_per_http_client_and_single_use_pop() {
    let profile = presets::chrome_160_macos();
    let client_a = HttpClient::new_isolated(&profile, None).expect("client_a");
    let client_b = HttpClient::new_isolated(&profile, None).expect("client_b");
    let client_a_fresh = client_a.clone_with_fresh_pool().expect("client_a_fresh");

    // Distinct isolated clients & fresh pools MUST NOT share a TlsSessionCache.
    assert!(!Arc::ptr_eq(
        &client_a.tls_sessions(),
        &client_b.tls_sessions()
    ));
    assert!(!Arc::ptr_eq(
        &client_a.tls_sessions(),
        &client_a_fresh.tls_sessions()
    ));

    let key = TlsSessionKey::new("example.com", 443, "h2,http/1.1", "direct", &profile);
    client_a
        .tls_sessions()
        .store_ticket(key.clone(), vec![0xA1, 0xA2], Duration::from_secs(60));
    assert!(
        client_b.tls_sessions().take_ticket(&key).is_none(),
        "client B must never see client A's TLS tickets"
    );
    assert!(
        client_a_fresh.tls_sessions().take_ticket(&key).is_none(),
        "fresh pool must start with an empty TLS ticket cache"
    );

    // Single-use pop under contention: 1 ticket stored -> 2 callers pop -> exact 1 succeeds.
    let first = client_a.tls_sessions().take_ticket(&key);
    let second = client_a.tls_sessions().take_ticket(&key);
    assert_eq!(first, Some(vec![0xA1, 0xA2]));
    assert!(second.is_none(), "ticket must be single-use (no replay)");
}

#[test]
fn tls_ticket_cache_lru_eviction_and_proxy_key_isolation() {
    let cache = TlsSessionCache::default();
    let mac = presets::chrome_160_macos();
    let android = presets::pixel_9_pro_chrome_160();

    // Proxy credentials are hashed and never stored verbatim; different proxies produce distinct keys.
    let p1 = ProxyConfig::parse("http://secretuser:secretpass@127.0.0.1:8080").expect("p1");
    let p2 = ProxyConfig::parse("socks5h://other:pw@127.0.0.1:1080").expect("p2");
    let sig_direct = proxy_signature(None);
    let sig_proxy1 = proxy_signature(Some(&p1));
    let sig_proxy2 = proxy_signature(Some(&p2));
    assert_eq!(sig_direct, "direct");
    assert!(!sig_proxy1.contains("secretpass"));
    assert!(!sig_proxy1.contains("secretuser"));
    assert_ne!(sig_direct, sig_proxy1);
    assert_ne!(sig_proxy1, sig_proxy2);

    let k_direct = TlsSessionKey::new("site.test", 443, "h2,http/1.1", &sig_direct, &mac);
    let k_proxy1 = TlsSessionKey::new("site.test", 443, "h2,http/1.1", &sig_proxy1, &mac);
    let k_android = TlsSessionKey::new("site.test", 443, "h2,http/1.1", &sig_direct, &android);
    cache.store_ticket(k_direct.clone(), vec![1], Duration::from_secs(60));
    assert!(cache.take_ticket(&k_proxy1).is_none());
    assert!(cache.take_ticket(&k_android).is_none());
    assert_eq!(cache.take_ticket(&k_direct), Some(vec![1]));

    // Per-key cap (`MAX_TICKETS_PER_KEY`) + bounded LRU across `DEFAULT_MAX_KEYS + 32` distinct hosts.
    let hot = TlsSessionKey::new("hot.test", 443, "h2,http/1.1", "direct", &mac);
    for i in 0..(MAX_TICKETS_PER_KEY + 3) {
        cache.store_ticket(hot.clone(), vec![i as u8], Duration::from_secs(60));
    }
    assert_eq!(cache.stats().tickets, MAX_TICKETS_PER_KEY);

    for i in 0..(DEFAULT_MAX_KEYS + 32) {
        let host = format!("host-{i}.test");
        let k = TlsSessionKey::new(&host, 443, "h2,http/1.1", "direct", &mac);
        cache.store_ticket(k, vec![(i & 0xff) as u8], Duration::from_secs(60));
    }
    assert!(cache.stats().keys <= DEFAULT_MAX_KEYS);
    assert!(
        cache.take_ticket(&hot).is_none(),
        "oldest LRU host must have been evicted once DEFAULT_MAX_KEYS was exceeded"
    );
}

#[tokio::test]
async fn streaming_html_preload_overlaps_slow_body_with_exact_one_wire_hit() {
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/s.css\">",
        "<script src=\"/a.js\"></script>",
        "<link rel=\"modulepreload\" href=\"/m.mjs\">",
        "</head><body><div id=\"box\">hello</div>"
    )
    .as_bytes()
    .to_vec();
    let chunk2 = concat!(
        "<script type=\"module\">import { val } from '/m.mjs'; window.__modVal = val;</script>",
        "</body></html>"
    )
    .as_bytes()
    .to_vec();

    let mut assets = HashMap::new();
    assets.insert(
        "/s.css".to_string(),
        ("text/css", "#box { color: rgb(12, 34, 56); }".to_string()),
    );
    assets.insert(
        "/a.js".to_string(),
        (
            "application/javascript",
            "window.__classicVal = 42;".to_string(),
        ),
    );
    assets.insert(
        "/m.mjs".to_string(),
        (
            "application/javascript",
            "export const val = 99;".to_string(),
        ),
    );

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2,
        body_delay: Duration::from_millis(180),
        assets,
        ..Default::default()
    })
    .await;

    let mut page = nav_isolated(
        &format!("{base}/"),
        Some("window.__classicVal === 42 && window.__modVal === 99"),
    )
    .await;

    let body_done = tel
        .body_finished_at
        .lock()
        .unwrap()
        .expect("body_finished_at recorded");

    for path in ["/s.css", "/a.js", "/m.mjs"] {
        let first = tel
            .first_seen(path)
            .unwrap_or_else(|| panic!("{path} was never requested"));
        assert!(
            first < body_done,
            "streaming preload for {path} must hit the server BEFORE </body> finishes sending (delta={:?})",
            first.saturating_duration_since(body_done)
        );
        assert_eq!(
            tel.hit_count(path),
            1,
            "coalesced streaming preload must produce EXACTLY 1 wire hit for {path}"
        );
    }

    assert_eq!(page.evaluate("String(window.__classicVal)").unwrap(), "42");
    assert_eq!(page.evaluate("String(window.__modVal)").unwrap(), "99");
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('box')).color")
            .unwrap(),
        "rgb(12, 34, 56)"
    );
}

#[tokio::test]
async fn streaming_html_gzip_chunked_overlaps_slow_body() {
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/gz.css\">",
        "<script src=\"/gz.js\"></script>",
        "</head><body><p>gzip-stream</p>"
    )
    .as_bytes()
    .to_vec();
    let chunk2 = b"</body></html>".to_vec();

    let mut assets = HashMap::new();
    assets.insert(
        "/gz.css".to_string(),
        ("text/css", "p { font-weight: 700; }".to_string()),
    );
    assets.insert(
        "/gz.js".to_string(),
        ("application/javascript", "window.__gzOk = 7;".to_string()),
    );

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2,
        body_delay: Duration::from_millis(180),
        gzip: true,
        assets,
        ..Default::default()
    })
    .await;

    let mut page = nav_isolated(&format!("{base}/"), Some("window.__gzOk === 7")).await;

    let body_done = tel.body_finished_at.lock().unwrap().expect("body_done");
    for path in ["/gz.css", "/gz.js"] {
        let first = tel.first_seen(path).expect("asset requested");
        assert!(
            first < body_done,
            "gzip streaming preload for {path} must arrive before </body> finishes"
        );
        assert_eq!(tel.hit_count(path), 1, "exact 1 wire hit for {path}");
    }
    assert_eq!(page.evaluate("String(window.__gzOk)").unwrap(), "7");
}

#[tokio::test]
async fn streaming_html_meta_csp_after_link_blocks_with_zero_wire_hits() {
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/denied-style.css\">",
        "<script src=\"/denied-script.js\"></script>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; style-src 'none'; script-src 'none'\">",
        "</head><body><h1>CSP Document</h1><p>Normal document body text for testing meta CSP gating.</p>"
    )
    .as_bytes()
    .to_vec();
    let chunk2 = b"</body></html>".to_vec();

    let mut assets = HashMap::new();
    assets.insert(
        "/denied-style.css".to_string(),
        ("text/css", "body{}".to_string()),
    );
    assets.insert(
        "/denied-script.js".to_string(),
        ("application/javascript", "window.__bad = 1;".to_string()),
    );

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2,
        body_delay: Duration::from_millis(120),
        assets,
        ..Default::default()
    })
    .await;

    let mut page = nav_isolated(&format!("{base}/"), None).await;

    assert_eq!(
        tel.hit_count("/denied-style.css"),
        0,
        "meta CSP appearing after <link> in <head> must block stylesheet with 0 wire hits"
    );
    assert_eq!(
        tel.hit_count("/denied-script.js"),
        0,
        "meta CSP appearing after <script> in <head> must block script with 0 wire hits"
    );
    assert_eq!(
        page.evaluate("String(typeof window.__bad)").unwrap(),
        "undefined"
    );
}

#[tokio::test]
async fn streaming_html_302_redirect_never_leaks_pre_redirect_preloads() {
    let redir_body = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/leaked.css\">",
        "<script src=\"/leaked.js\"></script>",
        "</head><body>redirecting...</body></html>"
    )
    .to_string();
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/real.css\">",
        "</head><body>final"
    )
    .as_bytes()
    .to_vec();
    let chunk2 = b"</body></html>".to_vec();

    let mut assets = HashMap::new();
    assets.insert("/leaked.css".to_string(), ("text/css", "a{}".to_string()));
    assets.insert(
        "/leaked.js".to_string(),
        ("application/javascript", "1;".to_string()),
    );
    assets.insert("/real.css".to_string(), ("text/css", "b{}".to_string()));

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2,
        body_delay: Duration::from_millis(140),
        assets,
        redirect_from: Some(("/start".to_string(), "/final".to_string(), redir_body)),
        ..Default::default()
    })
    .await;

    let _page = nav_isolated(&format!("{base}/start"), None).await;

    assert_eq!(tel.redirect_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        tel.hit_count("/leaked.css"),
        0,
        "302 redirect response body must NEVER trigger preloads"
    );
    assert_eq!(
        tel.hit_count("/leaked.js"),
        0,
        "302 redirect response body must NEVER trigger preloads"
    );
    let body_done = tel.body_finished_at.lock().unwrap().expect("body_done");
    let real_first = tel.first_seen("/real.css").expect("/real.css fetched");
    assert!(
        real_first < body_done,
        "final 200 HTML after 302 must still stream preloads before </body> finishes"
    );
    assert_eq!(tel.hit_count("/real.css"), 1);
}

#[tokio::test]
async fn streaming_html_get_follow_with_controller_drives_wave1_controller() {
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"/ctrl.css\">",
        "</head><body>controller-test"
    )
    .as_bytes()
    .to_vec();
    let chunk2 = b"</body></html>".to_vec();

    let mut assets = HashMap::new();
    assets.insert("/ctrl.css".to_string(), ("text/css", "h1{}".to_string()));

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2,
        body_delay: Duration::from_millis(150),
        assets,
        ..Default::default()
    })
    .await;

    let profile = presets::chrome_160_macos();
    let client = HttpClient::new_isolated(&profile, None)
        .expect("client")
        .with_subresource_cache(Arc::new(SubresourceCache::new()));

    let (resp, ctrl) = streaming_html::get_follow_with_controller(
        &client,
        &format!("{base}/"),
        5,
        &profile,
        true,
        Duration::from_secs(5),
    )
    .await
    .expect("get_follow_with_controller");

    assert_eq!(resp.status, 200);
    let mut ctrl = ctrl.expect("controller created for 200 HTML");
    assert_eq!(ctrl.dispatched_url_count(), 1);
    ctrl.join_inflight(Duration::from_secs(5)).await;

    let body_done = tel.body_finished_at.lock().unwrap().expect("body_done");
    let first = tel.first_seen("/ctrl.css").expect("/ctrl.css hit");
    assert!(first < body_done);
    assert_eq!(tel.hit_count("/ctrl.css"), 1);
}

#[tokio::test]
async fn fallback_stylesheet_csp_honors_nonce_when_exceeding_streaming_cap() {
    // Emit 14 nonced external stylesheets (> LIVE_PRELOAD_CAPS[4] == 12) so
    // stylesheets #12 and #13 bypass streaming preload and exercise the
    // `preloaded.is_none()` fallback CSP check in `fetch_build_subresources`,
    // alongside 1 un-nonced stylesheet that must still be refused (0 hits).
    let mut head = String::from("<!doctype html><html><head>");
    let mut assets = HashMap::new();
    for i in 0..14 {
        let path = format!("/s-{i}.css");
        head.push_str(&format!(
            "<link rel=\"stylesheet\" href=\"{path}\" nonce=\"ok\">"
        ));
        let css = if i == 13 {
            "#tail { color: rgb(9, 8, 7); }".to_string()
        } else {
            format!(".c{i} {{ opacity: 1; }}")
        };
        assets.insert(path, ("text/css", css));
    }
    head.push_str(
        "<link rel=\"stylesheet\" href=\"/no-nonce.css\"></head><body><div id=\"tail\">ok</div>",
    );
    assets.insert(
        "/no-nonce.css".to_string(),
        ("text/css", "#tail { color: rgb(255, 0, 0); }".to_string()),
    );

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1: head.into_bytes(),
        chunk2: b"</body></html>".to_vec(),
        doc_extra_headers: "Content-Security-Policy: style-src 'nonce-ok'\r\n".to_string(),
        assets,
        ..Default::default()
    })
    .await;

    let mut page = nav_isolated(&format!("{base}/"), None).await;
    for i in 0..14 {
        assert_eq!(
            tel.hit_count(&format!("/s-{i}.css")),
            1,
            "nonced stylesheet /s-{i}.css (including >12 fallback) must load with 1 hit"
        );
    }
    assert_eq!(
        tel.hit_count("/no-nonce.css"),
        0,
        "un-nonced stylesheet must be blocked by style-src 'nonce-ok'"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('tail')).color")
            .unwrap(),
        "rgb(9, 8, 7)"
    );
}

#[tokio::test]
async fn streaming_modulepreload_plus_module_script_coalesces_to_one_wire_hit() {
    // Standard Vite/Next/X.com pattern: `<link rel="modulepreload">` followed by
    // `<script type="module" src>` on a client with NO SubresourceCache and
    // `Cache-Control: no-store`. Must overlap slow body with EXACTLY 1 wire hit.
    let chunk1 = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"modulepreload\" href=\"/entry.mjs\">",
        "<script type=\"module\" src=\"/entry.mjs\"></script>",
        "</head><body><div id=\"app\">module-coalesce</div>"
    )
    .as_bytes()
    .to_vec();
    let mut assets = HashMap::new();
    assets.insert(
        "/entry.mjs".to_string(),
        (
            "application/javascript",
            "window.__entryCoalesced = 123;".to_string(),
        ),
    );

    let (base, tel) = spawn_chunked_server(MockServerOpts {
        chunk1,
        chunk2: b"</body></html>".to_vec(),
        body_delay: Duration::from_millis(160),
        asset_cache_control: "no-store",
        assets,
        ..Default::default()
    })
    .await;

    let mut page = nav_isolated(&format!("{base}/"), Some("window.__entryCoalesced === 123")).await;
    let body_done = tel.body_finished_at.lock().unwrap().expect("body_done");
    let first = tel.first_seen("/entry.mjs").expect("/entry.mjs hit");
    assert!(
        first < body_done,
        "modulepreload must arrive before </body> finishes"
    );
    assert_eq!(
        tel.hit_count("/entry.mjs"),
        1,
        "modulepreload + <script type=module src> must coalesce to EXACTLY 1 wire hit without SubresourceCache"
    );
    assert_eq!(
        page.evaluate("String(window.__entryCoalesced)").unwrap(),
        "123"
    );
}
