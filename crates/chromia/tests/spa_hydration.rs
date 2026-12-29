//! Offline integration tests for Phase 5 SPA Hydration primitives:
//! - Multi-`<script type="module">` execution (external + inline + relative static imports)
//! - `document.currentScript` (`parentElement`, attributes, `null` for modules/outside)
//!   and dynamic `import("/_app/...")` resolution from classic scripts & `evaluate()`
//! - `<script nomodule>` skipping without issuing HTTP requests
//! - `SpaWaitOptions` (`wait_for_selector`, `wait_for_function`, `wait_for_network_idle_ms`)
//!   on delayed async fetch + DOM mount, plus explicit timeout errors
//! - Module loader CSP enforcement, `data:` module support, unsafe scheme rejection,
//!   and verifying `op_net_fetch_sync` never writes stray `/tmp/fetched_script_*.js` files.

use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
struct Route {
    content_type: &'static str,
    body: String,
    delay: Duration,
}

impl Route {
    fn new(content_type: &'static str, body: impl Into<String>, delay: Duration) -> Self {
        Self {
            content_type,
            body: body.into(),
            delay,
        }
    }
    fn html(body: impl Into<String>) -> Self {
        Self::new("text/html; charset=utf-8", body, Duration::ZERO)
    }
    fn js(body: impl Into<String>) -> Self {
        Self::new(
            "application/javascript; charset=utf-8",
            body,
            Duration::ZERO,
        )
    }
    fn json_delayed(body: impl Into<String>, delay: Duration) -> Self {
        Self::new("application/json; charset=utf-8", body, delay)
    }
}

/// Spawn a local HTTP/1.1 test server on a dedicated OS thread so synchronous
/// fetches (`op_net_fetch_sync`) on the test's `current_thread` Tokio runtime
/// never starve the server accept/response tasks.
fn spawn_spa_server(entries: &[(&str, Route)]) -> (String, Arc<Mutex<Vec<String>>>) {
    let routes: HashMap<String, Route> = entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("spa fixture runtime");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let routes = Arc::new(routes);
            let hits = Arc::new(Mutex::new(Vec::new()));
            let hits_clone = hits.clone();
            let _ = tx.send((format!("http://127.0.0.1:{port}"), hits));

            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                let hits = hits_clone.clone();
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
                        .unwrap_or("/")
                        .to_string();
                    hits.lock().unwrap().push(path.clone());

                    let (status, ct, body, delay) = match routes.get(&path) {
                        Some(r) => ("200 OK", r.content_type, r.body.as_str(), r.delay),
                        None => (
                            "404 Not Found",
                            "text/plain; charset=utf-8",
                            "not found",
                            Duration::ZERO,
                        ),
                    };
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });
    rx.recv().expect("spa fixture server startup")
}

async fn nav_spa(
    url: &str,
    profile: chromia::stealth::StealthProfile,
    budget: Duration,
    wait: Option<&SpaWaitOptions>,
) -> Result<Page, deno_core::error::AnyError> {
    let client = HttpClient::new(&profile).unwrap();
    Page::navigate_with_client_state_budget_and_wait(
        url,
        profile,
        client,
        None,
        1,
        Some(budget),
        wait,
    )
    .await
}

fn eval_str(page: &mut Page, expr: &str) -> String {
    page.evaluate(expr).unwrap()
}

#[tokio::test]
async fn multi_module_scripts_all_execute_in_same_isolate() {
    // Mirrors pixelscan.net (Angular ESM): polyfills.js + main.js + inline module.
    let html = r#"<!doctype html>
<html>
<head>
  <title>Multi Module</title>
  <script type="module" src="/polyfills.js"></script>
  <script type="module" src="/main.js"></script>
  <script type="module">
    globalThis.__modOrder = (globalThis.__modOrder || []);
    globalThis.__modOrder.push("inline-mod");
    globalThis.__inlineMeta = import.meta.url;
  </script>
  <script type="module">
    throw new Error("module-boom-diagnostic");
  </script>
</head>
<body><div id="app">shell</div></body>
</html>"#;

    let (base, _) = spawn_spa_server(&[
        ("/", Route::html(html)),
        (
            "/polyfills.js",
            Route::js(
                r#"
            globalThis.__modOrder = (globalThis.__modOrder || []);
            globalThis.__modOrder.push("polyfills");
            globalThis.__polyMeta = import.meta.url;
            "#,
            ),
        ),
        (
            "/chunk.js",
            Route::js(r#"export const label = "hydrated-from-chunk";"#),
        ),
        (
            "/main.js",
            Route::js(
                r#"
            import { label } from "./chunk.js";
            globalThis.__modOrder = (globalThis.__modOrder || []);
            globalThis.__modOrder.push("main:" + label);
            globalThis.__mainMeta = import.meta.url;
            document.getElementById("app").textContent = label;
            "#,
            ),
        ),
    ]);
    let mut page = nav_spa(
        &format!("{base}/"),
        presets::chrome_148_ru(),
        Duration::from_secs(10),
        None,
    )
    .await
    .expect("multi-module page should load");

    let order = page
        .evaluate("JSON.stringify(globalThis.__modOrder)")
        .unwrap();
    assert_eq!(
        order, r#"["polyfills","main:hydrated-from-chunk","inline-mod"]"#,
        "all 3 module scripts (polyfills + main + inline) must execute in document order"
    );
    assert_eq!(
        page.text_of("#app"),
        Some("hydrated-from-chunk".to_string())
    );
    assert_eq!(
        page.evaluate("globalThis.__polyMeta").unwrap(),
        format!("{base}/polyfills.js")
    );
    assert_eq!(
        page.evaluate("globalThis.__mainMeta").unwrap(),
        format!("{base}/main.js")
    );

    #[cfg(feature = "debug")]
    {
        let diag = page.diagnostics(20);
        assert!(
            diag.script_errors
                .iter()
                .any(|e| e.contains("module-boom-diagnostic")),
            "ES module errors must be captured in diagnostics.script_errors: {:?}",
            diag.script_errors
        );
    }
}

#[tokio::test]
async fn classic_current_script_and_dynamic_relative_import_hydrate_sveltekit_pattern() {
    // Mirrors crates.io/crates/tokio SvelteKit bootstrap pattern:
    // classic inline script reads `document.currentScript.parentElement`,
    // then calls `Promise.all([import("/_app/start.js"), import("/_app/app.js")])`.
    let html = r#"<!doctype html>
<html>
<head>
  <title>SvelteKit Pattern</title>
  <script type="module">
    globalThis.__moduleCurrentScript = document.currentScript === null;
  </script>
</head>
<body>
  <div id="svelte-host" data-role="mount">
    <script id="boot-script" data-boot="yes">
      const cs = document.currentScript;
      globalThis.__csId = cs ? cs.id : "NULL";
      globalThis.__csParentId = (cs && cs.parentElement) ? cs.parentElement.id : "NULL";
      globalThis.__csAttr = cs ? cs.getAttribute("data-boot") : "NULL";
      Promise.all([
        import("/_app/immutable/entry/start.js"),
        import("/_app/immutable/entry/app.js"),
      ]).then(([kit, app]) => {
        kit.start(app, cs.parentElement);
      }).catch((e) => {
        globalThis.__bootErr = String(e);
      });
    </script>
  </div>
  <script id="ext-classic" src="/ext-classic.js"></script>
</body>
</html>"#;

    let (base, _) = spawn_spa_server(&[
        ("/crates/tokio", Route::html(html)),
        (
            "/ext-classic.js",
            Route::js(
                r#"globalThis.__extCsId = document.currentScript ? document.currentScript.id : "NULL";"#,
            ),
        ),
        (
            "/_app/immutable/chunks/shared.js",
            Route::js(r#"export const crateName = "tokio 1.44.0";"#),
        ),
        (
            "/_app/immutable/chunks/coexist.js",
            Route::js(r#"export const originTag = "page-a";"#),
        ),
        (
            "/_app/immutable/entry/app.js",
            Route::js(
                r#"
            import { crateName } from "../chunks/shared.js";
            export function render(target) {
                const h1 = document.createElement("h1");
                h1.id = "crate-heading";
                h1.textContent = crateName;
                target.appendChild(h1);
            }
            "#,
            ),
        ),
        (
            "/_app/immutable/entry/start.js",
            Route::js(
                r#"
            export function start(app, element) {
                app.render(element);
                globalThis.__svelteStarted = true;
            }
            "#,
            ),
        ),
    ]);
    let wait = SpaWaitOptions {
        wait_for_selector: Some("#crate-heading".to_string()),
        wait_for_function: Some("() => globalThis.__svelteStarted === true".to_string()),
        wait_for_network_idle_ms: None,
        ..Default::default()
    };
    let mut page = nav_spa(
        &format!("{base}/crates/tokio"),
        presets::chrome_148_ru(),
        Duration::from_secs(10),
        Some(&wait),
    )
    .await
    .expect("SvelteKit pattern page should hydrate cleanly");

    assert_eq!(eval_str(&mut page, "globalThis.__csId"), "boot-script");
    assert_eq!(
        eval_str(&mut page, "globalThis.__csParentId"),
        "svelte-host"
    );
    assert_eq!(eval_str(&mut page, "globalThis.__csAttr"), "yes");
    assert_eq!(eval_str(&mut page, "globalThis.__extCsId"), "ext-classic");
    assert_eq!(
        eval_str(&mut page, "String(globalThis.__moduleCurrentScript)"),
        "true"
    );
    assert_eq!(
        eval_str(&mut page, "String(document.currentScript === null)"),
        "true"
    );
    assert_eq!(
        eval_str(&mut page, "typeof globalThis.__bootErr"),
        "undefined"
    );
    assert_eq!(
        page.text_of("#crate-heading"),
        Some("tokio 1.44.0".to_string())
    );

    // Dynamic import from evaluate() AND deferred timer inside wait_for_spa()
    // must resolve against this page's URL even after a sibling Page on the
    // same OS thread navigates/evaluates on a different origin!
    let mut other_page = Page::from_html_with_url(
        "<!doctype html><html><body>other</body></html>",
        "https://other-origin.invalid/sub/page",
        Some(presets::chrome_148_ru()),
    )
    .await
    .unwrap();
    page.evaluate(
        r#"
        import("/_app/immutable/chunks/shared.js").then(m => { globalThis.__evalDynImport = m.crateName; });
        setTimeout(() => {
            import("/_app/immutable/chunks/coexist.js").then(m => { globalThis.__waitDynImport = m.originTag; });
        }, 30);
        "#,
    )
    .unwrap();
    // Clobber thread-local ACTIVE_DOCUMENT_URL via sibling page before wait_for_spa().
    other_page.evaluate("1").unwrap();
    let eval_wait = SpaWaitOptions {
        wait_for_function: Some(
            "globalThis.__evalDynImport === 'tokio 1.44.0' && globalThis.__waitDynImport === 'page-a'"
                .to_string(),
        ),
        ..Default::default()
    };
    page.wait_for_spa(&eval_wait, Duration::from_secs(5))
        .await
        .expect(
        "dynamic import from evaluate() and wait_for_spa() should resolve against this page's URL",
    );
}

#[tokio::test]
async fn nomodule_scripts_are_skipped_without_http_requests() {
    let html = r#"<!doctype html>
<html>
<head>
  <script nomodule>globalThis.__legacyInline = true;</script>
  <script nomodule src="/legacy-bundle.js"></script>
  <script type="module" src="/modern-bundle.js"></script>
  <script type="module" nomodule>globalThis.__moduleWithNomodule = true;</script>
</head>
<body><p id="out">init</p></body>
</html>"#;

    let (base, hits) = spawn_spa_server(&[
        ("/nomod", Route::html(html)),
        (
            "/legacy-bundle.js",
            Route::js("globalThis.__legacyExt = true;"),
        ),
        (
            "/modern-bundle.js",
            Route::js(
                r#"globalThis.__modernRan = true; document.getElementById("out").textContent = "modern";"#,
            ),
        ),
    ]);
    let mut page = nav_spa(
        &format!("{base}/nomod"),
        presets::chrome_148_ru(),
        Duration::from_secs(10),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        eval_str(&mut page, "typeof globalThis.__legacyInline"),
        "undefined"
    );
    assert_eq!(
        eval_str(&mut page, "typeof globalThis.__legacyExt"),
        "undefined"
    );
    assert_eq!(
        eval_str(&mut page, "String(globalThis.__modernRan)"),
        "true"
    );
    assert_eq!(
        eval_str(&mut page, "String(globalThis.__moduleWithNomodule)"),
        "true"
    );
    assert_eq!(page.text_of("#out"), Some("modern".to_string()));

    let paths = hits.lock().unwrap().clone();
    assert!(
        !paths.iter().any(|p| p == "/legacy-bundle.js"),
        "nomodule external script must NEVER be fetched over HTTP; saw {paths:?}"
    );
}

#[tokio::test]
async fn spa_wait_primitives_wait_for_delayed_fetch_and_dom_mount() {
    let html = r#"<!doctype html>
<html>
<head><title>Delayed SPA</title></head>
<body>
  <div id="root">loading...</div>
  <script>
    setTimeout(() => {
      fetch("/api/delayed").then(r => r.json()).then(data => {
        const el = document.createElement("h1");
        el.id = "hydrated-ok";
        el.textContent = data.title;
        document.getElementById("root").appendChild(el);
        globalThis.__SPA_READY = true;
      });
    }, 100);
  </script>
</body>
</html>"#;

    let (base, _) = spawn_spa_server(&[
        ("/spa", Route::html(html)),
        (
            "/api/delayed",
            Route::json_delayed(r#"{"title":"Hydrated Async"}"#, Duration::from_millis(160)),
        ),
    ]);
    let profile = presets::chrome_148_ru();

    // 1. wait_for_selector
    let wait_sel = SpaWaitOptions {
        wait_for_selector: Some("#hydrated-ok".to_string()),
        ..Default::default()
    };
    let mut page1 = nav_spa(
        &format!("{base}/spa"),
        profile.clone(),
        Duration::from_secs(10),
        Some(&wait_sel),
    )
    .await
    .expect("wait_for_selector should resolve once #hydrated-ok mounts");
    assert_eq!(
        page1.text_of("#hydrated-ok"),
        Some("Hydrated Async".to_string())
    );

    // 2. wait_for_function + wait_for_network_idle_ms combined
    let wait_both = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: Some("globalThis.__SPA_READY === true".to_string()),
        wait_for_network_idle_ms: Some(150),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut page2 = nav_spa(
        &format!("{base}/spa"),
        profile,
        Duration::from_secs(10),
        Some(&wait_both),
    )
    .await
    .expect("wait_for_function + wait_for_network_idle_ms should resolve cleanly");
    assert!(
        t0.elapsed() >= Duration::from_millis(350),
        "should wait for 100ms timer + 160ms fetch + 150ms idle window (elapsed={:?})",
        t0.elapsed()
    );
    assert_eq!(
        page2.text_of("#hydrated-ok"),
        Some("Hydrated Async".to_string())
    );
}

async fn assert_spa_timeout(
    url: &str,
    profile: chromia::stealth::StealthProfile,
    wait: &SpaWaitOptions,
) {
    let t0 = Instant::now();
    let err = match nav_spa(url, profile, Duration::from_millis(400), Some(wait)).await {
        Ok(_) => panic!("unmatched SPA wait condition must fail with timeout"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("timed out"),
        "expected timeout error, got: {err}"
    );
    assert!(
        t0.elapsed() < Duration::from_millis(2000),
        "SPA wait outlived 400ms budget: {:?}",
        t0.elapsed()
    );
}

#[tokio::test]
async fn spa_wait_unmatched_selector_and_function_time_out_promptly() {
    let html = r#"<!doctype html><html><body><div id="only">hello</div></body></html>"#;
    let (base, _) = spawn_spa_server(&[("/static", Route::html(html))]);
    let profile = presets::chrome_148_ru();
    let url = format!("{base}/static");

    // Unmatched selector returns timeout Err within tight budget
    assert_spa_timeout(
        &url,
        profile.clone(),
        &SpaWaitOptions {
            wait_for_selector: Some("#does-not-exist".to_string()),
            ..Default::default()
        },
    )
    .await;

    // Unmatched function returns timeout Err within tight budget
    assert_spa_timeout(
        &url,
        profile,
        &SpaWaitOptions {
            wait_for_function: Some("() => false".to_string()),
            ..Default::default()
        },
    )
    .await;
}

#[tokio::test]
async fn module_csp_and_no_stray_tmp_fetched_script_write() {
    // 1. Dynamic data: module honors CSP `script-src`
    let denied_html = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self'">
</head>
<body>
  <script>
    import("data:text/javascript,globalThis.__dataModDenied=1;")
      .catch(e => { globalThis.__dataModErr = String(e); });
  </script>
</body>
</html>"#;

    let allowed_html = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self' data:">
</head>
<body>
  <script>
    import("data:text/javascript;base64,Z2xvYmFsVGhpcy5fX2RhdGFNb2RBbGxvd2VkID0gNDI7")
      .catch(e => { globalThis.__dataModAllowErr = String(e); });
  </script>
</body>
</html>"#;

    // 2. Large (>10 KB) dynamically appended classic script via op_net_fetch_sync
    //    must NOT write `/tmp/fetched_script_<len>.js`.
    let big_body = format!("globalThis.__bigRan = true; /* {} */", "x".repeat(12_345));
    let expected_tmp = format!("/tmp/fetched_script_{}.js", big_body.len());
    let _ = std::fs::remove_file(&expected_tmp);

    let big_html = r#"<!doctype html>
<html><body>
  <script>
    const s = document.createElement("script");
    s.src = "/big.js";
    document.body.appendChild(s);
  </script>
</body></html>"#;

    let (base, _) = spawn_spa_server(&[
        ("/csp-deny", Route::html(denied_html)),
        ("/csp-allow", Route::html(allowed_html)),
        ("/big-page", Route::html(big_html)),
        ("/big.js", Route::js(big_body)),
    ]);
    let mut profile = presets::chrome_148_ru();
    profile.enforce_csp = true;

    let wait_err = SpaWaitOptions {
        wait_for_function: Some("typeof globalThis.__dataModErr === 'string'".to_string()),
        ..Default::default()
    };
    let mut page1 = nav_spa(
        &format!("{base}/csp-deny"),
        profile.clone(),
        Duration::from_secs(10),
        Some(&wait_err),
    )
    .await
    .unwrap();
    assert_eq!(
        eval_str(&mut page1, "typeof globalThis.__dataModDenied"),
        "undefined"
    );

    let wait_ok = SpaWaitOptions {
        wait_for_function: Some("globalThis.__dataModAllowed === 42".to_string()),
        ..Default::default()
    };
    let mut page2 = nav_spa(
        &format!("{base}/csp-allow"),
        profile.clone(),
        Duration::from_secs(10),
        Some(&wait_ok),
    )
    .await
    .unwrap();
    assert_eq!(
        eval_str(&mut page2, "typeof globalThis.__dataModAllowErr"),
        "undefined"
    );

    let mut page3 = nav_spa(
        &format!("{base}/big-page"),
        profile,
        Duration::from_secs(10),
        None,
    )
    .await
    .unwrap();
    assert_eq!(eval_str(&mut page3, "String(globalThis.__bigRan)"), "true");
    assert!(
        !std::path::Path::new(&expected_tmp).exists(),
        "op_net_fetch_sync must NOT write stray file {expected_tmp}"
    );
}
