//! Integration tests for parallel & ordered async dynamic `<script>` and
//! `<link rel="stylesheet">` loading via shared-pool `op_fetch_resource_async`:
//! 1. 55+ concurrent webpack-style chunks (`createElement('script')`, default
//!    `async === true`) exceeding legacy `MAX_SYNC_FETCH_PER_PAGE = 30`.
//! 2. Ordered dynamic scripts (`s.async = false`): parallel fetch + strict
//!    insertion-order execution, continuing gracefully past HTTP 404 failures.
//! 3. WHATWG HTML §4.12.1.1 `"force async"` on `HTMLScriptElement.async`.
//! 4. CSP `script-src-elem` / `style-src-elem` + `nonce`, `securitypolicyviolation`,
//!    and `window.fetch` tamper immunity (plus `data:` scripts).
//! 5. Warm-reuse `generation` isolation & 100-cycle ordered-queue GC reclamation.

use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use deno_core::v8;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
struct RouteSpec {
    status: u16,
    content_type: String,
    body: String,
    delay: Duration,
}

impl RouteSpec {
    fn ok(content_type: &str, body: impl Into<String>, delay_ms: u64) -> Self {
        Self {
            status: 200,
            content_type: content_type.to_string(),
            body: body.into(),
            delay: Duration::from_millis(delay_ms),
        }
    }

    fn not_found(delay_ms: u64) -> Self {
        Self {
            status: 404,
            content_type: "text/plain".to_string(),
            body: "not found".to_string(),
            delay: Duration::from_millis(delay_ms),
        }
    }
}

struct FixtureServer {
    base_url: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    max_concurrent: Arc<AtomicUsize>,
}

impl FixtureServer {
    fn spawn(routes: HashMap<String, RouteSpec>) -> Self {
        let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));
        let (hits_bg, max_bg) = (Arc::clone(&hits), Arc::clone(&max_concurrent));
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
                    let (routes, hits, active, max_c) = (
                        Arc::clone(&routes),
                        Arc::clone(&hits_bg),
                        Arc::clone(&active),
                        Arc::clone(&max_bg),
                    );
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
                            .unwrap_or("/")
                            .to_string();
                        *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;

                        let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_c.fetch_max(cur, Ordering::SeqCst);
                        let spec = routes
                            .get(&path)
                            .cloned()
                            .unwrap_or_else(|| RouteSpec::not_found(0));
                        if !spec.delay.is_zero() {
                            tokio::time::sleep(spec.delay).await;
                        }
                        active.fetch_sub(1, Ordering::SeqCst);

                        let status_line = match spec.status {
                            200 => "200 OK",
                            404 => "404 Not Found",
                            _ => "500 Internal Server Error",
                        };
                        let resp = format!(
                            "HTTP/1.1 {status_line}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
                            spec.content_type, spec.body.len(), spec.body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
        });

        Self {
            base_url: rx.recv().expect("fixture server startup"),
            hits,
            max_concurrent,
        }
    }

    fn hit_count(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }

    fn peak_concurrency(&self) -> usize {
        self.max_concurrent.load(Ordering::SeqCst)
    }
}

fn eval_json(page: &mut Page, expr: &str) -> Value {
    let raw = page.evaluate(expr).expect("evaluate json");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

async fn navigate_fixture(url: &str, wait_fn: Option<&str>) -> Page {
    let profile = presets::chrome_160_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let wait = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: wait_fn.map(ToString::to_string),
        wait_for_network_idle_ms: Some(250),
        ..Default::default()
    };
    Page::navigate_with_client_state_budget_and_wait(
        url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    )
    .await
    .expect("navigate fixture")
}

#[tokio::test]
async fn parallel_55_webpack_chunks_exceed_sync_cap_and_run_concurrently() {
    const CHUNK_COUNT: usize = 55;
    let html = format!(
        r#"<!doctype html><html><head><title>webpack-55</title></head><body>
<div id="root">loading</div>
<script>
  window.__chunks = []; window.__loads = 0; window.__errCount = 0; window.__done = false;
  for (let i = 0; i < {CHUNK_COUNT}; i++) {{
    const s = document.createElement('script');
    s.src = `/chunk-${{i}}.js`;
    s.addEventListener('load', () => {{
      if (++window.__loads + window.__errCount === {CHUNK_COUNT}) {{
        document.getElementById('root').textContent = 'mounted:' + window.__chunks.length;
        window.__done = true;
      }}
    }});
    s.addEventListener('error', () => {{
      if (window.__loads + ++window.__errCount === {CHUNK_COUNT}) window.__done = true;
    }});
    document.head.appendChild(s);
  }}
</script></body></html>"#
    );

    let mut routes = HashMap::from([(
        "/index.html".to_string(),
        RouteSpec::ok("text/html; charset=utf-8", html, 0),
    )]);
    for i in 0..CHUNK_COUNT {
        routes.insert(
            format!("/chunk-{i}.js"),
            RouteSpec::ok(
                "application/javascript; charset=utf-8",
                format!("window.__chunks.push({i});"),
                150,
            ),
        );
    }

    let srv = FixtureServer::spawn(routes);
    let started = Instant::now();
    let mut page = navigate_fixture(
        &format!("{}/index.html", srv.base_url),
        Some("window.__done === true"),
    )
    .await;
    let elapsed = started.elapsed();

    let res = eval_json(
        &mut page,
        r#"JSON.stringify({
            done: window.__done,
            loads: window.__loads,
            errors: window.__errCount,
            count: window.__chunks.length,
            unique: new Set(window.__chunks).size,
            root: document.getElementById('root').textContent,
            pending: (globalThis._chromia && globalThis._chromia.__pendingScripts) || 0,
        })"#,
    );

    assert_eq!(res["done"], true, "all 55 chunks must complete: {res}");
    assert_eq!(res["loads"], CHUNK_COUNT as u64, "{res}");
    assert_eq!(res["errors"], 0, "{res}");
    assert_eq!(res["count"], CHUNK_COUNT as u64, "{res}");
    assert_eq!(res["unique"], CHUNK_COUNT as u64, "{res}");
    assert_eq!(res["root"], format!("mounted:{CHUNK_COUNT}"));
    assert_eq!(res["pending"], 0, "pending scripts must drain to 0: {res}");
    assert!(
        srv.peak_concurrency() >= 4,
        "expected concurrent server fetches (>=4), got peak={}",
        srv.peak_concurrency()
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "55 × 150ms chunks took {elapsed:?} — expected parallel execution << 8.25s serial"
    );
}

#[tokio::test]
async fn ordered_dynamic_scripts_fetch_in_parallel_and_execute_in_insertion_order() {
    let html = r#"<!doctype html><html><head><title>ordered-scripts</title></head><body>
<script>
  window.__order = []; window.__events = []; window.__batch1Done = false;
  window.__batch2 = []; window.__batch2Done = false;
  const batch1 = ['/s1.js', '/s2.js', '/s3.js', '/s4.js', '/s5.js'];
  let b1Finished = 0;
  batch1.forEach((src, idx) => {
    const s = document.createElement('script');
    s.async = false;
    s.src = src;
    s.addEventListener('load', () => {
      window.__events.push('load:' + (idx + 1));
      if (++b1Finished === batch1.length) window.__batch1Done = true;
    });
    s.addEventListener('error', () => {
      window.__events.push('err:' + (idx + 1));
      if (++b1Finished === batch1.length) window.__batch1Done = true;
    });
    document.head.appendChild(s);
  });
</script></body></html>"#;

    let mut routes = HashMap::from([
        (
            "/ordered.html".to_string(),
            RouteSpec::ok("text/html; charset=utf-8", html, 0),
        ),
        (
            "/s1.js".to_string(),
            RouteSpec::ok(
                "application/javascript",
                "window.__order.push(1); window.__events.push('exec:1');",
                220,
            ),
        ),
        (
            "/b2-1.js".to_string(),
            RouteSpec::ok("application/javascript", "window.__batch2.push('a');", 140),
        ),
        ("/b2-2-missing.js".to_string(), RouteSpec::not_found(10)),
        (
            "/b2-3.js".to_string(),
            RouteSpec::ok("application/javascript", "window.__batch2.push('c');", 10),
        ),
        (
            "/b2-4.js".to_string(),
            RouteSpec::ok("application/javascript", "window.__batch2.push('d');", 10),
        ),
    ]);
    for idx in 2..=5 {
        routes.insert(
            format!("/s{idx}.js"),
            RouteSpec::ok(
                "application/javascript",
                format!("window.__order.push({idx}); window.__events.push('exec:{idx}');"),
                10,
            ),
        );
    }

    let srv = FixtureServer::spawn(routes);
    let started = Instant::now();
    let mut page = navigate_fixture(
        &format!("{}/ordered.html", srv.base_url),
        Some("window.__batch1Done === true"),
    )
    .await;
    let b1_elapsed = started.elapsed();

    let v1 = eval_json(
        &mut page,
        r#"JSON.stringify({
            done: window.__batch1Done, order: window.__order, events: window.__events,
            pending: (globalThis._chromia && globalThis._chromia.__pendingScripts) || 0,
        })"#,
    );
    assert_eq!(v1["done"], true, "{v1}");
    assert_eq!(v1["order"], serde_json::json!([1, 2, 3, 4, 5]), "{v1}");
    assert_eq!(
        v1["events"],
        serde_json::json!([
            "exec:1", "load:1", "exec:2", "load:2", "exec:3", "load:3", "exec:4", "load:4",
            "exec:5", "load:5"
        ]),
        "ordered scripts must execute and fire load in strict insertion order: {v1}"
    );
    assert_eq!(v1["pending"], 0, "{v1}");
    assert!(
        srv.peak_concurrency() >= 2,
        "ordered scripts should still fetch in parallel (peak={})",
        srv.peak_concurrency()
    );
    assert!(
        b1_elapsed < Duration::from_secs(2),
        "ordered batch took {b1_elapsed:?}"
    );

    // Batch 2: HTTP 404 in slot #2 fires 'error' in order and does NOT stall #3/#4
    page.evaluate_async(
        r#"(() => {
            const urls = ['/b2-1.js', '/b2-2-missing.js', '/b2-3.js', '/b2-4.js'];
            let done = 0;
            urls.forEach((src, i) => {
                const s = document.createElement('script');
                s.async = false;
                s.src = src;
                s.addEventListener('load', () => { if (++done === urls.length) window.__batch2Done = true; });
                s.addEventListener('error', () => {
                    window.__batch2.push('err:' + (i + 1));
                    if (++done === urls.length) window.__batch2Done = true;
                });
                document.head.appendChild(s);
            });
        })()"#,
        Duration::from_secs(3),
    )
    .await
    .expect("batch2 evaluate_async");

    let v2 = eval_json(
        &mut page,
        r#"JSON.stringify({
            done: window.__batch2Done, batch2: window.__batch2,
            pending: (globalThis._chromia && globalThis._chromia.__pendingScripts) || 0,
        })"#,
    );
    assert_eq!(v2["done"], true, "{v2}");
    assert_eq!(v2["batch2"], serde_json::json!(["a", "err:2", "c", "d"]));
    assert_eq!(v2["pending"], 0, "{v2}");
}

#[tokio::test]
async fn html_script_element_force_async_whatwg_parity() {
    let html = r#"<!doctype html><html><head>
  <script id="p-noattr"></script>
  <script id="p-async" async></script>
  <script id="p-async-val" async="async"></script>
</head><body></body></html>"#;

    let mut page = Page::from_html_with_url(
        html,
        "https://force-async.example/test",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("build page");

    let v = eval_json(
        &mut page,
        r#"JSON.stringify((() => {
            const pNoAttr = document.getElementById('p-noattr');
            const pAsync = document.getElementById('p-async');
            const pAsyncVal = document.getElementById('p-async-val');

            const dyn = document.createElement('script');
            const dynInitialAsync = dyn.async;
            const dynInitialHasAttr = dyn.hasAttribute('async');

            dyn.async = false;
            const afterSetFalse = dyn.async;
            const hasAttrAfterFalse = dyn.hasAttribute('async');
            dyn.setAttribute('async', '');
            const afterSetAttr = dyn.async;
            dyn.removeAttribute('async');
            const afterRemoveAttr = dyn.async;

            const dyn2 = document.createElement('script');
            dyn2.async = true;
            const d2AfterTrue = dyn2.async;
            const d2AttrVal = dyn2.getAttribute('async');
            dyn2.removeAttribute('async');
            const d2AfterRemove = dyn2.async;

            const dynNs = document.createElementNS('http://www.w3.org/1999/xhtml', 'script');
            return {
                parserNoAttr: pNoAttr.async === false && !pNoAttr.hasAttribute('async'),
                parserAsync: pAsync.async === true && pAsync.hasAttribute('async'),
                parserAsyncVal: pAsyncVal.async === true && pAsyncVal.hasAttribute('async'),
                dynInitialAsync, dynInitialHasAttr, afterSetFalse, hasAttrAfterFalse,
                afterSetAttr, afterRemoveAttr, d2AfterTrue, d2AttrVal, d2AfterRemove,
                dynNsAsync: dynNs.async === true && !dynNs.hasAttribute('async'),
            };
        })())"#,
    );

    assert_eq!(
        v,
        serde_json::json!({
            "parserNoAttr": true, "parserAsync": true, "parserAsyncVal": true,
            "dynInitialAsync": true, "dynInitialHasAttr": false,
            "afterSetFalse": false, "hasAttrAfterFalse": false,
            "afterSetAttr": true, "afterRemoveAttr": false,
            "d2AfterTrue": true, "d2AttrVal": "", "d2AfterRemove": false,
            "dynNsAsync": true,
        })
    );
}

#[tokio::test]
async fn csp_script_src_elem_nonce_stylesheet_and_window_fetch_tamper_immunity() {
    let html = r#"<!doctype html><html><head>
  <meta http-equiv="Content-Security-Policy"
        content="connect-src 'none'; script-src 'nonce-allow123'; style-src 'nonce-css456'">
  <title>csp-async-loader</title>
</head><body>
  <main>
    <h1>Dynamic Resource Policy Fixture</h1>
    <p>Verifies script-src-elem, style-src-elem, nonce matching, and fetch tamper immunity.</p>
    <div id="styled" class="ok-box">Styled</div>
    <div id="denied" class="denied-box">Untrusted</div>
  </main>
  <script nonce="allow123">
    window.fetch = function () { throw new Error('tampered-window-fetch'); };
    window.__spv = [];
    document.addEventListener('securitypolicyviolation', (e) => {
      window.__spv.push({ uri: e['block' + 'edURI'], dir: e.effectiveDirective });
    });
    window.__res = {
      allowedScriptRan: false, allowedScriptEvent: null,
      deniedScriptRan: false, deniedScriptEvent: null,
      allowedCssEvent: null, deniedCssEvent: null,
      dataScriptRan: 0, dataScriptEvent: null, done: false,
    };
    let remaining = 5;
    const finishOne = () => {
      if (--remaining === 0) {
        window.__res.styledColor = getComputedStyle(document.getElementById('styled')).color;
        window.__res.deniedColor = getComputedStyle(document.getElementById('denied')).color;
        window.__res.spv = window.__spv;
        window.__res.done = true;
      }
    };
    const addEl = (tag, attrs, key) => {
      const e = document.createElement(tag);
      for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
      e.addEventListener('load', () => { window.__res[key] = 'load'; finishOne(); });
      e.addEventListener('error', () => { window.__res[key] = 'error'; finishOne(); });
      document.head.appendChild(e);
    };
    addEl('script', { nonce: 'allow123', src: '/allowed.js' }, 'allowedScriptEvent');
    addEl('script', { src: '/untrusted.js' }, 'deniedScriptEvent');
    addEl('link', { rel: 'stylesheet', nonce: 'css456', href: '/allowed.css' }, 'allowedCssEvent');
    addEl('link', { rel: 'stylesheet', href: '/untrusted.css' }, 'deniedCssEvent');
    addEl('script', { nonce: 'allow123', src: 'data:text/javascript,window.__res.dataScriptRan=42;' }, 'dataScriptEvent');
  </script>
</body></html>"#;

    let routes = HashMap::from([
        (
            "/csp.html".to_string(),
            RouteSpec::ok("text/html; charset=utf-8", html, 0),
        ),
        (
            "/allowed.js".to_string(),
            RouteSpec::ok(
                "application/javascript",
                "window.__res.allowedScriptRan = true;",
                20,
            ),
        ),
        (
            "/untrusted.js".to_string(),
            RouteSpec::ok(
                "application/javascript",
                "window.__res.deniedScriptRan = true;",
                0,
            ),
        ),
        (
            "/allowed.css".to_string(),
            RouteSpec::ok("text/css", ".ok-box { color: rgb(11, 22, 33); }", 20),
        ),
        (
            "/untrusted.css".to_string(),
            RouteSpec::ok("text/css", ".denied-box { color: rgb(255, 0, 0); }", 0),
        ),
    ]);

    let srv = FixtureServer::spawn(routes);
    let mut profile = presets::chrome_160_windows();
    profile.enforce_csp = true;
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let wait = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: Some("window.__res && window.__res.done === true".to_string()),
        wait_for_network_idle_ms: Some(250),
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{}/csp.html", srv.base_url),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    )
    .await
    .expect("navigate csp fixture");

    let res = eval_json(&mut page, "JSON.stringify(window.__res)");
    assert_eq!(res["done"], true, "{res}");
    assert_eq!(res["allowedScriptRan"], true, "{res}");
    assert_eq!(res["allowedScriptEvent"], "load", "{res}");
    assert_eq!(res["deniedScriptRan"], false, "{res}");
    assert_eq!(res["deniedScriptEvent"], "error", "{res}");
    assert_eq!(res["allowedCssEvent"], "load", "{res}");
    assert_eq!(res["styledColor"], "rgb(11, 22, 33)", "{res}");
    assert_eq!(res["deniedCssEvent"], "error", "{res}");
    assert_ne!(res["deniedColor"], "rgb(255, 0, 0)", "{res}");
    assert_eq!(res["dataScriptRan"], 42, "{res}");
    assert_eq!(res["dataScriptEvent"], "load", "{res}");
    let spv = res["spv"].as_array().expect("spv array");
    assert!(
        spv.iter().any(|e| e["uri"]
            .as_str()
            .is_some_and(|u| u.ends_with("/untrusted.js"))),
        "expected securitypolicyviolation for /untrusted.js: {res}"
    );
    assert!(
        spv.iter().any(|e| e["uri"]
            .as_str()
            .is_some_and(|u| u.ends_with("/untrusted.css"))),
        "expected securitypolicyviolation for /untrusted.css: {res}"
    );
    assert_eq!(
        srv.hit_count("/untrusted.js"),
        0,
        "CSP-denied script must NOT hit network"
    );
    assert_eq!(
        srv.hit_count("/untrusted.css"),
        0,
        "CSP-denied stylesheet must NOT hit network"
    );
}

#[tokio::test]
async fn warm_reuse_generation_isolation_and_ordered_queue_gc_reclamation() {
    let mut routes = HashMap::from([(
        "/host.html".to_string(),
        RouteSpec::ok(
            "text/html; charset=utf-8",
            "<!doctype html><html><head><title>host</title></head><body></body></html>",
            0,
        ),
    )]);
    for i in 0..4 {
        routes.insert(
            format!("/slow-{i}.js"),
            RouteSpec::ok("application/javascript", "window.__staleLeak = true;", 350),
        );
    }

    let srv = FixtureServer::spawn(routes);
    let mut page = navigate_fixture(&format!("{}/host.html", srv.base_url), None).await;

    // Synchronously launch 4 slow scripts (2 async + 2 ordered), then immediately reset
    page.evaluate(
        r#"(() => {
            for (let i = 0; i < 4; i++) {
                const s = document.createElement('script');
                s.async = (i % 2 === 0);
                s.src = `/slow-${i}.js`;
                document.head.appendChild(s);
            }
        })()"#,
    )
    .expect("kick slow scripts");

    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><head></head><body><script>window.__fresh = true;</script></body></html>",
        &format!("{}/fresh.html", srv.base_url),
    );
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(550))
        .await;

    let isolated = eval_json(
        &mut page,
        r#"JSON.stringify({
            fresh: window.__fresh === true,
            noStale: typeof window.__staleLeak === 'undefined',
            pending: (globalThis._chromia && globalThis._chromia.__pendingScripts) || 0,
        })"#,
    );
    assert_eq!(isolated["fresh"], true, "{isolated}");
    assert_eq!(
        isolated["noStale"], true,
        "stale scripts from previous generation must be dropped: {isolated}"
    );
    assert_eq!(isolated["pending"], 0, "{isolated}");

    // 100-cycle ordered-script insertion + reset GC check (zero v8::Global leaks)
    let baseline_live = {
        let rt = page.event_loop().runtime_mut().inner();
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    for i in 0..100u32 {
        page.evaluate(&format!(
            "(() => {{ const s = document.createElement('script'); s.async = false; \
             s.src = 'data:text/javascript,window.__gcIter={i};'; document.head.appendChild(s); }})()"
        ))
        .expect("append ordered data script");
        page.reset_for_reuse();
        page.reload_html(
            "<!doctype html><html><head></head><body></body></html>",
            &format!("{}/gc-{i}.html", srv.base_url),
        );
    }
    for _ in 0..6 {
        page.event_loop().runtime_mut().collect_garbage();
    }
    let after_gc_live = {
        let rt = page.event_loop().runtime_mut().inner();
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc_live <= baseline_live + 16,
        "100 ordered-script cycles leaked native handles (baseline={baseline_live}, after_gc={after_gc_live})"
    );
}
