//! C1 offline E2E integration tests for the per-instance cross-tab
//! `SubresourceCache`:
//! - 2-tab static (`<script src>`, `<link rel="stylesheet">`) + dynamic
//!   (`op_fetch_resource_async`) immutable/`max-age` cache hits (`cache_hits >= 4`,
//!   strictly 1 upstream hit), `CaptureRule` recording on cache hits, zero-footprint
//!   stealth, and strict cross-instance isolation (Instance B gets 0 hits).
//! - `disable_subresource_cache: true` disables caching per instance.
//! - Non-cacheable responses (`Set-Cookie`, `Vary: Cookie`, `Cache-Control: no-store`,
//!   and JS `fetch()` JSON) are never cached.
//! - Hot `NetworkPolicy` (`block_url_patterns`) overrides cached entries, and
//!   `clear_subresource_cache` purges all entries so subsequent navigations refetch.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use chromia::host::{
    CaptureQuery, CaptureRule, CreateInstanceRequest, CreateTabRequest, InstanceManager,
    NetworkPolicy, NetworkRulesConfig, UrlPattern,
};
use chromia::stealth::presets::chrome_160_linux;

#[derive(Default)]
struct HitCounters {
    static_js: AtomicUsize,
    static_css: AtomicUsize,
    dyn_js: AtomicUsize,
    dyn_css: AtomicUsize,
    cookie_js: AtomicUsize,
    vary_js: AtomicUsize,
    no_store_js: AtomicUsize,
    api_json: AtomicUsize,
}

struct CacheTestServer {
    base_url: String,
    hits: Arc<HitCounters>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl CacheTestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local C1 cache test server");
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(HitCounters::default());
        let stop = Arc::new(Notify::new());
        let hits_bg = Arc::clone(&hits);
        let stop_bg = Arc::clone(&stop);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_bg.notified() => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else { break; };
                        let hits_conn = Arc::clone(&hits_bg);
                        tokio::spawn(async move {
                            let Some(req) = read_http_request(&mut stream).await else {
                                return;
                            };
                            let path = req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/");

                            let (status, ct, extra, body) = route_request(path, &hits_conn);
                            write_status(&mut stream, status, ct, extra, body).await;
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            hits,
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn page_a_counts(&self) -> [usize; 4] {
        [
            self.hits.static_js.load(Ordering::SeqCst),
            self.hits.static_css.load(Ordering::SeqCst),
            self.hits.dyn_js.load(Ordering::SeqCst),
            self.hits.dyn_css.load(Ordering::SeqCst),
        ]
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

type RouteReply = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [u8],
);

fn hit_ok(
    ctr: &AtomicUsize,
    ct: &'static str,
    hdrs: &'static [(&'static str, &'static str)],
    body: &'static [u8],
) -> RouteReply {
    ctr.fetch_add(1, Ordering::SeqCst);
    ("200 OK", ct, hdrs, body)
}

fn route_request(path: &str, hits: &HitCounters) -> RouteReply {
    const IMMUT_YEAR: &[(&str, &str)] = &[("Cache-Control", "public, max-age=31536000, immutable")];
    const IMMUT_HOUR: &[(&str, &str)] = &[("Cache-Control", "public, max-age=3600, immutable")];
    const IMMUT_COOKIE: &[(&str, &str)] = &[
        ("Cache-Control", "public, max-age=3600, immutable"),
        ("Set-Cookie", "c1_sid=secret; Path=/"),
    ];
    const IMMUT_VARY: &[(&str, &str)] = &[
        ("Cache-Control", "public, max-age=3600, immutable"),
        ("Vary", "Cookie"),
    ];
    match path {
        "/page-a" => (
            "200 OK",
            "text/html; charset=utf-8",
            IMMUT_HOUR,
            PAGE_A_HTML.as_bytes(),
        ),
        "/page-noncache" => (
            "200 OK",
            "text/html; charset=utf-8",
            &[],
            PAGE_NONCACHE_HTML.as_bytes(),
        ),
        "/static-bundle.js" => hit_ok(
            &hits.static_js,
            "application/javascript",
            IMMUT_YEAR,
            b"window.__staticJs = (window.__staticJs || 0) + 1;",
        ),
        "/static-theme.css" => hit_ok(
            &hits.static_css,
            "text/css",
            IMMUT_YEAR,
            b"body { color: rgb(12, 34, 56); }",
        ),
        "/dyn-chunk.js" => hit_ok(
            &hits.dyn_js,
            "application/javascript",
            IMMUT_HOUR,
            b"window.__dynJs = 'chunk-ok';",
        ),
        "/dyn-style.css" => hit_ok(
            &hits.dyn_css,
            "text/css",
            &[("Cache-Control", "private, max-age=3600")],
            b"#dyn { display: block; }",
        ),
        "/cookie-script.js" => hit_ok(
            &hits.cookie_js,
            "application/javascript",
            IMMUT_COOKIE,
            b"window.__cookieJs = (window.__cookieJs || 0) + 1;",
        ),
        "/vary-cookie.js" => hit_ok(
            &hits.vary_js,
            "application/javascript",
            IMMUT_VARY,
            b"window.__varyJs = (window.__varyJs || 0) + 1;",
        ),
        "/no-store.js" => hit_ok(
            &hits.no_store_js,
            "application/javascript",
            &[("Cache-Control", "no-store")],
            b"window.__noStoreJs = (window.__noStoreJs || 0) + 1;",
        ),
        "/api/data.json" => hit_ok(
            &hits.api_json,
            "application/json",
            IMMUT_HOUR,
            br#"{"v":42}"#,
        ),
        _ => ("404 Not Found", "text/plain", &[], b"not found"),
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 65_536 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0)
        .min(1024 * 1024);
    let target = header_end + content_len;
    while buf.len() < target {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Some(head)
}

async fn write_status(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

const PAGE_A_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Cache Page A</title>
  <link rel="stylesheet" href="/static-theme.css">
  <script src="/static-bundle.js"></script>
</head>
<body>
  <main><h1>Subresource Cache Verification Page</h1><p>Static and dynamic assets loaded here.</p></main>
  <script>
    window.__dynCss = false;
    const s = document.createElement('script');
    s.src = '/dyn-chunk.js';
    s.onerror = () => { window.__dynJsErr = true; };
    document.head.appendChild(s);
    const l = document.createElement('link');
    l.rel = 'stylesheet';
    l.href = '/dyn-style.css';
    l.onload = () => { window.__dynCss = true; };
    document.head.appendChild(l);
  </script>
</body>
</html>"#;

const PAGE_NONCACHE_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Non-Cacheable Page</title>
  <script src="/cookie-script.js"></script>
  <script src="/vary-cookie.js"></script>
  <script src="/no-store.js"></script>
</head>
<body>
  <main><h1>Non-Cacheable Subresource Verification</h1><p>Ensuring sensitive assets bypass cache.</p></main>
  <script>
    fetch('/api/data.json').then(r => r.json()).then(d => { window.__apiVal = d.v; });
  </script>
</body>
</html>"#;

fn base_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

fn tab_nav(url: String) -> CreateTabRequest {
    CreateTabRequest {
        url: Some(url),
        activate: true,
        max_iterations: Some(1),
        ..Default::default()
    }
}

#[tokio::test]
async fn cross_tab_static_and_dynamic_cache_hits_isolation_and_stealth() {
    let server = CacheTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id_a = "c1-inst-a";
    let id_b = "c1-inst-b";

    let mut req_a = base_req(id_a);
    req_a.network_rules = Some(NetworkRulesConfig {
        capture_rules: vec![CaptureRule {
            id: "bundle-cap".to_string(),
            url_pattern: UrlPattern::Substring("/static-bundle.js".to_string()),
            methods: vec!["GET".to_string()],
            content_types: vec![],
            max_body_bytes: 16_384,
            capture_request_headers: false,
            capture_request_body: false,
        }],
        ws_capture_rules: vec![],
        policy: NetworkPolicy::default(),
    });
    mgr.create_instance(req_a).await.expect("create inst A");

    // Tab 1 cold navigation populates all 4 cacheable subresources (2 static + 2 dynamic).
    mgr.navigate(id_a, &server.url("/page-a"), 1)
        .await
        .expect("tab1 navigate");
    assert_eq!(mgr.evaluate(id_a, "window.__staticJs").await.unwrap(), "1");
    assert_eq!(
        mgr.evaluate(id_a, "window.__dynJs").await.unwrap(),
        "chunk-ok"
    );
    assert_eq!(mgr.evaluate(id_a, "window.__dynCss").await.unwrap(), "true");
    assert_eq!(server.page_a_counts(), [1, 1, 1, 1]);

    let stats_cold = mgr
        .subresource_cache_stats(id_a)
        .await
        .unwrap()
        .expect("cache enabled by default");
    assert_eq!(stats_cold.entries, 4, "stats={stats_cold:?}");
    assert_eq!(stats_cold.hits, 0);
    assert!(stats_cold.bytes_used > 0);

    // Tab 2 within Instance A hits cache for ALL 4 subresources (0 extra wire hits).
    mgr.create_tab(id_a, tab_nav(server.url("/page-a")))
        .await
        .expect("tab2 navigate");
    assert_eq!(mgr.evaluate(id_a, "window.__staticJs").await.unwrap(), "1");
    assert_eq!(
        mgr.evaluate(id_a, "window.__dynJs").await.unwrap(),
        "chunk-ok"
    );
    assert_eq!(mgr.evaluate(id_a, "window.__dynCss").await.unwrap(), "true");

    // Upstream counters stay strictly 1 across both tabs.
    assert_eq!(server.page_a_counts(), [1, 1, 1, 1]);

    let stats_warm = mgr
        .subresource_cache_stats(id_a)
        .await
        .unwrap()
        .expect("cache stats");
    assert!(stats_warm.hits >= 4, "expected >= 4 hits: {stats_warm:?}");
    let bw_a = mgr.bandwidth_stats(id_a).await.unwrap();
    assert!(
        bw_a.cache_hits >= 4,
        "bandwidth meter cache_hits must track hits: {bw_a:?}"
    );

    // CaptureRule still records cache hits (with duration_ms == 0).
    let caps = mgr
        .get_captured_responses(id_a, &CaptureQuery::default())
        .await
        .unwrap();
    assert_eq!(caps.len(), 2, "cold + cached /static-bundle.js captured");
    assert_eq!(caps[1].duration_ms, 0);

    // Zero-footprint stealth check on Tab 2 with active subresource cache hits.
    let stealth = mgr
        .evaluate(
            id_a,
            r#"JSON.stringify({
                leaked: Reflect.ownKeys(globalThis).filter(k => /chromia|__bo_|subresource|cache_hit|interceptor|bandwidth/i.test(String(k))).map(String),
                globalSyms: Object.getOwnPropertySymbols(globalThis).length,
                fetchNative: Function.prototype.toString.call(fetch).includes('[native code]'),
                fetchSyms: Object.getOwnPropertySymbols(fetch).length
            })"#,
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stealth).unwrap();
    assert_eq!(parsed["leaked"], serde_json::json!([]), "stealth={stealth}");
    assert_eq!(parsed["globalSyms"], 0, "stealth={stealth}");
    assert_eq!(parsed["fetchNative"], true);
    assert_eq!(parsed["fetchSyms"], 0);

    // Strict tenant isolation: Instance B gets 0 cache hits and fetches fresh from server.
    mgr.create_instance(base_req(id_b))
        .await
        .expect("create inst B");
    mgr.navigate(id_b, &server.url("/page-a"), 1)
        .await
        .expect("inst B navigate");
    let stats_b = mgr
        .subresource_cache_stats(id_b)
        .await
        .unwrap()
        .expect("inst B cache stats");
    assert_eq!(
        stats_b.hits, 0,
        "Instance B must never hit Instance A cache"
    );
    assert_eq!(mgr.bandwidth_stats(id_b).await.unwrap().cache_hits, 0);
    assert_eq!(server.page_a_counts(), [2, 2, 2, 2]);

    mgr.destroy_instance(id_a, false).await.unwrap();
    mgr.destroy_instance(id_b, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn disable_subresource_cache_bypasses_all_caching() {
    let server = CacheTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "c1-disabled";

    let mut req = base_req(id);
    req.disable_subresource_cache = true;
    mgr.create_instance(req).await.expect("create instance");

    assert!(mgr.subresource_cache_stats(id).await.unwrap().is_none());
    mgr.clear_subresource_cache(id)
        .await
        .expect("clear is clean no-op when disabled");

    mgr.navigate(id, &server.url("/page-a"), 1)
        .await
        .expect("tab1 navigate");
    mgr.create_tab(id, tab_nav(server.url("/page-a")))
        .await
        .expect("tab2 navigate");

    assert_eq!(server.page_a_counts(), [2, 2, 2, 2]);
    assert_eq!(mgr.bandwidth_stats(id).await.unwrap().cache_hits, 0);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn set_cookie_vary_cookie_no_store_and_fetch_never_cache() {
    let server = CacheTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "c1-noncache";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    mgr.navigate(id, &server.url("/page-noncache"), 1)
        .await
        .expect("tab1 navigate");
    assert_eq!(mgr.evaluate(id, "window.__apiVal").await.unwrap(), "42");

    mgr.create_tab(id, tab_nav(server.url("/page-noncache")))
        .await
        .expect("tab2 navigate");
    assert_eq!(mgr.evaluate(id, "window.__apiVal").await.unwrap(), "42");

    // Every non-cacheable subresource & fetch() JSON MUST hit the upstream server twice.
    assert_eq!(server.hits.cookie_js.load(Ordering::SeqCst), 2);
    assert_eq!(server.hits.vary_js.load(Ordering::SeqCst), 2);
    assert_eq!(server.hits.no_store_js.load(Ordering::SeqCst), 2);
    assert_eq!(server.hits.api_json.load(Ordering::SeqCst), 2);

    let stats = mgr
        .subresource_cache_stats(id)
        .await
        .unwrap()
        .expect("cache enabled");
    assert_eq!(stats.entries, 0, "stats={stats:?}");
    assert_eq!(stats.hits, 0, "stats={stats:?}");
    assert_eq!(mgr.bandwidth_stats(id).await.unwrap().cache_hits, 0);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn hot_block_policy_overrides_cache_and_clear_cache_forces_refetch() {
    let server = CacheTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "c1-policy-clear";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    // Tab 1 populates all 4 subresources into cache.
    mgr.navigate(id, &server.url("/page-a"), 1)
        .await
        .expect("tab1 navigate");
    assert_eq!(
        mgr.subresource_cache_stats(id)
            .await
            .unwrap()
            .unwrap()
            .entries,
        4
    );

    // Hot-install block_url_patterns targeting two already-cached scripts.
    mgr.set_network_rules(
        id,
        NetworkRulesConfig {
            capture_rules: vec![],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                block_url_patterns: vec![
                    UrlPattern::Substring("/static-bundle.js".to_string()),
                    UrlPattern::Substring("/dyn-chunk.js".to_string()),
                ],
                ..Default::default()
            },
        },
    )
    .await
    .expect("install block policy");

    // Tab 2: Policy MUST override cached scripts (blocked, 0 execution),
    // while unblocked cached stylesheets still serve from cache!
    mgr.create_tab(id, tab_nav(server.url("/page-a")))
        .await
        .expect("tab2 navigate under block policy");
    assert_eq!(
        mgr.evaluate(id, "typeof window.__staticJs").await.unwrap(),
        "undefined"
    );
    assert_eq!(
        mgr.evaluate(id, "typeof window.__dynJs").await.unwrap(),
        "undefined"
    );
    assert_eq!(mgr.evaluate(id, "window.__dynCss").await.unwrap(), "true");

    let bw = mgr.bandwidth_stats(id).await.unwrap();
    assert!(bw.requests_blocked >= 2, "bw={bw:?}");
    assert!(
        bw.cache_hits >= 2,
        "stylesheets should still hit cache: {bw:?}"
    );
    assert_eq!(server.hits.static_js.load(Ordering::SeqCst), 1);
    assert_eq!(server.hits.dyn_js.load(Ordering::SeqCst), 1);

    // Clear policy + purge cache, then open Tab 3 -> all 4 refetch from upstream.
    mgr.set_network_rules(id, NetworkRulesConfig::default())
        .await
        .expect("clear rules");
    mgr.clear_subresource_cache(id)
        .await
        .expect("clear subresource cache");
    let after_clear = mgr.subresource_cache_stats(id).await.unwrap().unwrap();
    assert_eq!(after_clear.entries, 0);
    assert_eq!(after_clear.bytes_used, 0);

    mgr.create_tab(id, tab_nav(server.url("/page-a")))
        .await
        .expect("tab3 navigate after clear");
    assert_eq!(mgr.evaluate(id, "window.__staticJs").await.unwrap(), "1");
    assert_eq!(
        mgr.evaluate(id, "window.__dynJs").await.unwrap(),
        "chunk-ok"
    );
    assert_eq!(server.page_a_counts(), [2, 2, 2, 2]);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}
