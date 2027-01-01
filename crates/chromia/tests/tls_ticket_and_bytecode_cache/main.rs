//! Offline integration tests for Track N4:
//! 1. Profile-scoped TLS session ticket cache isolation, single-use pop & LRU eviction
//! 2. V8 classic script & ES module bytecode cache (hit, corrupted fallback, LRU eviction)
//! 3. Live HTTP chunk-streaming preload (overlap with slow body, gzip streaming,
//!    exact 1 wire hit, `<meta>` CSP barrier, `302` redirect isolation, Wave 1 controller,
//!    nonce-authenticated stylesheet fallback CSP, and modulepreload + module script coalescing)

mod mock_server;

use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::code_cache::{
    self, CodeCacheKey, CodeCacheStore, CompileCacheOutcome, MAX_SINGLE_ENTRY_BYTES,
    MIN_SCRIPT_BYTES,
};
use chromia::net::proxy::ProxyConfig;
use chromia::net::tls::session_cache::{
    DEFAULT_MAX_KEYS, MAX_TICKETS_PER_KEY, TlsSessionCache, TlsSessionKey, proxy_signature,
};
use chromia::net::{HttpClient, SubresourceCache, streaming_html};
use chromia::stealth::presets;
use deno_core::v8;
use mock_server::{
    MockServerOpts, large_classic_script, large_es_module, nav_isolated, spawn_chunked_server,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn compile_and_run_in_fresh_runtime(
    store: &Mutex<CodeCacheStore>,
    code: &str,
) -> (CompileCacheOutcome, i64) {
    let mut rt = BrowserJsRuntime::new(Dom::new());
    let ctx = rt.inner().main_context();
    v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
    v8::tc_scope!(let tc_scope, scope);
    let source = v8::String::new(tc_scope, code).expect("v8 string");
    let (maybe_script, outcome) = code_cache::compile_classic_script_with_store(
        tc_scope,
        source,
        code,
        None,
        store,
        MIN_SCRIPT_BYTES,
    );
    let script = maybe_script.expect("compiled script");
    let res = script.run(tc_scope).expect("script execution");
    assert!(
        !tc_scope.has_caught(),
        "script execution must not throw after cache lookup"
    );
    let val = res.integer_value(tc_scope).expect("i64 result");
    (outcome, val)
}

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

#[test]
fn v8_classic_script_bytecode_cache_hit_and_identical_result() {
    let store = Mutex::new(CodeCacheStore::default());
    let code = large_classic_script("hit-test");

    let (out1, val1) = compile_and_run_in_fresh_runtime(&store, &code);
    assert_eq!(out1, CompileCacheOutcome::MissStored);

    let (out2, val2) = compile_and_run_in_fresh_runtime(&store, &code);
    assert_eq!(
        out2,
        CompileCacheOutcome::HitAccepted,
        "second isolate must accept V8 bytecode cache (rejected() == false)"
    );
    assert_eq!(val1, val2, "cached bytecode execution must match cold run");

    let stats = store.lock().unwrap().stats();
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.rejections, 0);
    assert_eq!(stats.entries, 1);
    assert!(stats.total_bytes > 0);
}

#[test]
fn v8_classic_script_corrupted_bytecode_falls_back_gracefully() {
    let store = Mutex::new(CodeCacheStore::default());
    let code = large_classic_script("corrupt-fallback");
    let key = CodeCacheKey::for_source(&code, false);

    // Inject deliberately corrupted / invalid-version V8 cached bytecode.
    assert!(store.lock().unwrap().insert(
        key,
        Arc::from(vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22, 0x33])
    ));

    // Compile #1: V8 rejects corrupt bytes, falls back to normal compile cleanly,
    // executes identically, records rejection, and refreshes valid cached bytes.
    let (out1, val1) = compile_and_run_in_fresh_runtime(&store, &code);
    assert_eq!(out1, CompileCacheOutcome::HitRejectedFallback);
    assert!(val1 > 0);
    assert_eq!(store.lock().unwrap().stats().rejections, 1);

    // Compile #2: refreshed cache entry is now accepted with identical result.
    let (out2, val2) = compile_and_run_in_fresh_runtime(&store, &code);
    assert_eq!(out2, CompileCacheOutcome::HitAccepted);
    assert_eq!(val1, val2);
}

#[test]
fn v8_code_cache_bounded_lru_and_classic_vs_module_key_separation() {
    let src = large_classic_script("key-sep");
    let k_classic = CodeCacheKey::for_source(&src, false);
    let k_module = CodeCacheKey::for_source(&src, true);
    assert_ne!(
        k_classic, k_module,
        "classic and module keys must not collide"
    );

    let mut store = CodeCacheStore::new(2, 1024);
    assert!(store.insert(k_classic.clone(), Arc::from(vec![1u8; 600])));
    assert!(store.insert(k_module.clone(), Arc::from(vec![2u8; 600])));
    // 600 + 600 > 1024 -> k_classic evicted to stay under byte budget.
    assert_eq!(store.stats().entries, 1);
    assert_eq!(store.stats().total_bytes, 600);
    assert_eq!(store.stats().evictions, 1);
    assert!(store.get(&k_classic).is_none());
    assert!(store.get(&k_module).is_some());

    // Single entry above MAX_SINGLE_ENTRY_BYTES is rejected.
    let mut big_store = CodeCacheStore::new(8, MAX_SINGLE_ENTRY_BYTES * 2);
    assert!(!big_store.insert(k_classic, Arc::from(vec![0u8; MAX_SINGLE_ENTRY_BYTES + 1])));
}

#[tokio::test]
async fn v8_es_module_bytecode_cache_populates_and_reuses_across_isolates() {
    let mod_src = large_es_module("esm-cache");
    let html = b"<!doctype html><html><head><script type=\"module\" src=\"/big.mjs\"></script></head><body>ok</body></html>".to_vec();
    let mut assets = HashMap::new();
    assets.insert(
        "/big.mjs".to_string(),
        ("application/javascript; charset=utf-8", mod_src),
    );
    let (base, _) = spawn_chunked_server(MockServerOpts {
        chunk1: html,
        assets,
        ..Default::default()
    })
    .await;

    code_cache::clear_global_cache();
    let before = code_cache::global_stats();

    let wait = Some("typeof globalThis.__modCacheResult === 'number'");
    let mut page1 = nav_isolated(&format!("{base}/"), wait).await;
    let val1 = page1
        .evaluate("String(globalThis.__modCacheResult)")
        .expect("eval1");
    assert_ne!(val1, "undefined", "ES module must have executed on run 1");

    let after1 = code_cache::global_stats();
    assert!(
        after1.stores > before.stores,
        "ModuleLoader::code_cache_ready must populate global V8 bytecode cache (before={before:?}, after1={after1:?})"
    );

    let mut page2 = nav_isolated(&format!("{base}/"), wait).await;
    let val2 = page2
        .evaluate("String(globalThis.__modCacheResult)")
        .expect("eval2");
    assert_eq!(val1, val2, "cached ES module must produce identical output");

    let after2 = code_cache::global_stats();
    assert!(
        after2.hits > after1.hits,
        "second isolate must hit V8 ES module bytecode cache (after1={after1:?}, after2={after2:?})"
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
