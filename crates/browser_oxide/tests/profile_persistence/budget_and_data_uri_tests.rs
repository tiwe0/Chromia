//! Offline integration tests for:
//! - Contract P3-1: `Page::navigate_with_client_state_and_budget` wall-clock
//!   budgeting (zero budget, HTTP tarpit initial fetch, tarpit subresource,
//!   CPU-bound `while(true){}` V8 termination clamping, normal state restore).
//! - Inline `<script src="data:...">` decoding (percent-encoded, base64,
//!   uppercase/whitespace, empty MIME, ES module, CSP enforcement) and
//!   rejection of non-HTTP(S) schemes without issuing HTTP requests.

use crate::fixtures::{spawn_test_server, RouteResponse};
use browser_oxide::net::HttpClient;
use browser_oxide::profile_store::PersistedState;
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Spawn a TCP tarpit server that accepts connections and never sends a reply.
async fn spawn_tarpit_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// Spawn a local HTTP server where `/page` returns HTML immediately and
/// `/tarpit.js` hangs without replying.
async fn spawn_subresource_tarpit_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(1024);
                let mut tmp = [0u8; 512];
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 8192 {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/tarpit.js" {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return;
                }
                let body = r#"<!doctype html><html><head><script src="/tarpit.js"></script></head><body><h1>Hi</h1></body></html>"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn data_uri_classic_and_base64_scripts_execute_inline_without_http_requests() {
    // Base64 payloads:
    // "window.__b64 = '42';" -> d2luZG93Ll9fYjY0ID0gJzQyJzs=
    // "window.__upper = true;" -> d2luZG93Ll9fdXBwZXIgPSB0cnVlOw== (unpadded below)
    let html = r#"<!doctype html>
<html>
<head>
  <title>Data URI Scripts</title>
  <script src="data:text/javascript,window.__pct%20%3D%20'hello%20world'%3B"></script>
  <script src="data:text/javascript;charset=utf-8;base64,d2luZG93Ll9fYjY0ID0gJzQyJzs="></script>
  <script src="  DATA:application/javascript;base64,d2luZG93Ll9fdXBwZXIgPSB0cnVlOw  "></script>
  <script src="data:,window.__empty_mime = 'yes';"></script>
  <script src="data:image/png;base64,AAAA"></script>
  <script src="data:text/javascript"></script>
  <script src="javascript:void(0)"></script>
  <script src="blob:https://example.com/1234"></script>
  <script src="mailto:nobody@example.com"></script>
  <script src="about:blank"></script>
</head>
<body><p id="out">ready</p></body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/data-page".to_string(),
        RouteResponse::html(Vec::new(), html),
    );
    let (base, recorded) = spawn_test_server(routes).await;

    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let mut page = Page::navigate_with_client_state_and_budget(
        &format!("{base}/data-page"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("data: script page should load");

    let values = page
        .evaluate(
            "JSON.stringify({ pct: window.__pct, b64: window.__b64, upper: window.__upper, empty: window.__empty_mime })",
        )
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&values).unwrap();
    assert_eq!(parsed["pct"], "hello world");
    assert_eq!(parsed["b64"], "42");
    assert_eq!(parsed["upper"], true);
    assert_eq!(parsed["empty"], "yes");

    let reqs = recorded.lock().unwrap();
    let paths: Vec<&str> = reqs.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/data-page"],
        "data: and non-HTTP(S) script URIs must NEVER trigger HTTP requests; saw {paths:?}"
    );
}

#[tokio::test]
async fn data_uri_module_script_executes_inline_without_http_request() {
    // "export const v = 42; globalThis.__modB64 = v;" ->
    // ZXhwb3J0IGNvbnN0IHYgPSA0MjsgZ2xvYmFsVGhpcy5fX21vZEI2NCA9IHY7
    let b64_html = r#"<!doctype html>
<html>
<head>
  <script type="module" src="data:text/javascript;base64,ZXhwb3J0IGNvbnN0IHYgPSA0MjsgZ2xvYmFsVGhpcy5fX21vZEI2NCA9IHY7"></script>
</head>
<body><p>mod-b64</p></body>
</html>"#;

    let pct_html = r#"<!doctype html>
<html>
<head>
  <script type="module" src="data:text/javascript,globalThis.__modPct%20%3D%20'ok'%3B"></script>
</head>
<body><p>mod-pct</p></body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/mod-b64".to_string(),
        RouteResponse::html(Vec::new(), b64_html),
    );
    routes.insert(
        "/mod-pct".to_string(),
        RouteResponse::html(Vec::new(), pct_html),
    );
    let (base, recorded) = spawn_test_server(routes).await;

    let profile = presets::chrome_160_ru();
    let client1 = HttpClient::new(&profile).unwrap();
    let mut page1 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/mod-b64"),
        profile.clone(),
        client1,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("base64 module data: script page should load");
    assert_eq!(page1.evaluate("String(globalThis.__modB64)").unwrap(), "42");

    let client2 = HttpClient::new(&profile).unwrap();
    let mut page2 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/mod-pct"),
        profile,
        client2,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("percent-encoded module data: script page should load");
    assert_eq!(page2.evaluate("globalThis.__modPct").unwrap(), "ok");

    let reqs = recorded.lock().unwrap();
    let paths: Vec<&str> = reqs.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/mod-b64", "/mod-pct"],
        "module data: URIs must not trigger HTTP requests; saw {paths:?}"
    );
}

#[tokio::test]
async fn data_uri_script_honors_csp_enforcement() {
    let denied_html = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self'">
  <script src="data:text/javascript,window.__cspDenied = 'should-not-run';"></script>
</head>
<body><p>csp-policy-one</p></body>
</html>"#;

    let allowed_html = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self' data:">
  <script src="data:text/javascript,window.__cspAllowed = 'did-run';"></script>
</head>
<body><p>csp-policy-two</p></body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/csp-one".to_string(),
        RouteResponse::html(Vec::new(), denied_html),
    );
    routes.insert(
        "/csp-two".to_string(),
        RouteResponse::html(Vec::new(), allowed_html),
    );
    let (base, recorded) = spawn_test_server(routes).await;

    let mut profile = presets::chrome_160_ru();
    profile.enforce_csp = true;

    let client1 = HttpClient::new(&profile).unwrap();
    let mut page1 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/csp-one"),
        profile.clone(),
        client1,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .unwrap();
    assert_eq!(
        page1.evaluate("typeof window.__cspDenied").unwrap(),
        "undefined"
    );

    let client2 = HttpClient::new(&profile).unwrap();
    let mut page2 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/csp-two"),
        profile,
        client2,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .unwrap();
    assert_eq!(page2.evaluate("window.__cspAllowed").unwrap(), "did-run");

    let reqs = recorded.lock().unwrap();
    let paths: Vec<&str> = reqs.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, vec!["/csp-one", "/csp-two"]);
}

#[tokio::test]
async fn from_html_with_url_executes_data_uri_scripts_inline() {
    let html = r#"<!doctype html>
<html>
<head>
  <script src="data:text/javascript,window.__directPct = 'hi';"></script>
  <script src="data:text/javascript;base64,d2luZG93Ll9fZGlyZWN0QjY0ID0gOTk7"></script>
</head>
<body><p>direct</p></body>
</html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.com/test", None)
        .await
        .expect("from_html_with_url should decode data: scripts");
    assert_eq!(page.evaluate("window.__directPct").unwrap(), "hi");
    assert_eq!(page.evaluate("String(window.__directB64)").unwrap(), "99");
}

#[tokio::test]
async fn navigate_with_budget_zero_fails_immediately() {
    let mut routes = HashMap::new();
    routes.insert(
        "/fast".to_string(),
        RouteResponse::html(Vec::new(), "<html><body>fast</body></html>"),
    );
    let (base, recorded) = spawn_test_server(routes).await;

    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let t0 = Instant::now();
    let res = Page::navigate_with_client_state_and_budget(
        &format!("{base}/fast"),
        profile,
        client,
        None,
        1,
        Some(Duration::ZERO),
    )
    .await;
    assert!(res.is_err(), "zero budget must return Err");
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "zero budget should fail immediately"
    );
    assert!(
        recorded.lock().unwrap().is_empty(),
        "zero budget must not issue an HTTP request"
    );
}

#[tokio::test]
async fn navigate_with_budget_bounds_tarpit_initial_http_fetch() {
    let base = spawn_tarpit_server().await;
    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let t0 = Instant::now();
    let res = Page::navigate_with_client_state_and_budget(
        &format!("{base}/hang"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_millis(350)),
    )
    .await;
    let elapsed = t0.elapsed();
    let err = match res {
        Ok(_) => panic!("tarpit initial fetch should time out"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("timed out") || err.contains("budget"),
        "expected timeout/budget error, got: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "tarpit initial fetch took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn navigate_with_budget_bounds_tarpit_subresource_fetch() {
    let base = spawn_subresource_tarpit_server().await;
    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let t0 = Instant::now();
    let res = Page::navigate_with_client_state_and_budget(
        &format!("{base}/page"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_millis(400)),
    )
    .await;
    let elapsed = t0.elapsed();
    let err = match res {
        Ok(_) => panic!("tarpit subresource fetch should time out"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("timed out") || err.contains("budget"),
        "expected timeout/budget error, got: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "tarpit subresource fetch took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn navigate_with_budget_terminates_cpu_bound_js_promptly() {
    let html = r#"<!doctype html>
<html>
<head><title>Spin</title></head>
<body>
  <div id="marker">before-spin</div>
  <script>window.__before = 'reached'; while (true) {}</script>
  <script>window.__after = 'unreachable';</script>
</body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert("/spin".to_string(), RouteResponse::html(Vec::new(), html));
    let (base, _) = spawn_test_server(routes).await;

    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let t0 = Instant::now();
    let res = Page::navigate_with_client_state_and_budget(
        &format!("{base}/spin"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_millis(400)),
    )
    .await;
    let elapsed = t0.elapsed();

    let err = match res {
        Ok(_) => panic!("CPU-bound JS exceeding explicit nav_budget must return Err timeout"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("timed out") || err.contains("budget"),
        "expected timeout/budget error, got: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "CPU-bound JS outlived 400ms budget (elapsed {elapsed:?})"
    );
}

#[tokio::test]
async fn navigate_with_budget_restores_persisted_state_normally() {
    let html = r#"<!doctype html>
<html>
<head><title>State OK</title></head>
<body><p id="v">ok</p></body>
</html>"#;
    let mut routes = HashMap::new();
    routes.insert("/ok".to_string(), RouteResponse::html(Vec::new(), html));
    let (base, _) = spawn_test_server(routes).await;

    let mut state = PersistedState::default();
    let mut ls = HashMap::new();
    ls.insert("token".to_string(), "abc123".to_string());
    state.local_storage.insert(base.clone(), ls);

    let profile = presets::chrome_160_ru();
    let client = HttpClient::new(&profile).unwrap();
    let mut page = Page::navigate_with_client_state_and_budget(
        &format!("{base}/ok"),
        profile,
        client,
        Some(&state),
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("normal budgeted navigate should succeed");

    assert_eq!(
        page.evaluate("localStorage.getItem('token')").unwrap(),
        "abc123"
    );
}

#[tokio::test]
async fn dynamic_js_created_data_uri_scripts_and_fetch_execute_without_http_requests() {
    // Base64 payload for "window.__dynSyncB64 = 101;" -> d2luZG93Ll9fZHluU3luY0I2NCA9IDEwMTs=
    let main_html = r#"<!doctype html>
<html>
<head><title>Dynamic Data Scripts</title></head>
<body>
<p id="status">init</p>
<script>
  window.__urlCheck = new URL("data:text/javascript,1", location.href).href;

  // 1) Sync dynamic <script> with percent-encoded data: URI
  const s1 = document.createElement('script');
  s1.src = "data:text/javascript,window.__dynSyncPct%20%3D%20'sync-ok'%3B";
  window.__s1SrcProp = s1.src;
  document.head.appendChild(s1);

  // 2) Sync dynamic <script> with uppercase/charset/base64 data: URI
  const s2 = document.createElement('script');
  s2.src = "  DATA:application/javascript;charset=utf-8;base64,d2luZG93Ll9fZHluU3luY0I2NCA9IDEwMTs=  ";
  document.head.appendChild(s2);

  // 3) Nested dynamic data: scripts exceeding _MAX_SYNC_EVAL_DEPTH (4) so
  //    the 5th level exercises dom_bootstrap.js's async fetch(data:) path.
  function spawnNested(depth) {
    const sc = document.createElement('script');
    if (depth < 5) {
      sc.src = "data:text/javascript,spawnNested(" + (depth + 1) + ");";
    } else {
      sc.src = "data:text/javascript,window.__dynAsyncDone%20%3D%20'async-ok'%3B";
    }
    document.head.appendChild(sc);
  }
  spawnNested(0);

  // 4) Non-HTTP(S) dynamic scripts must not trigger HTTP fetches
  for (const bad of ["javascript:void(0)", "mailto:a@b.com", "about:blank"]) {
    const sb = document.createElement('script');
    sb.src = bad;
    document.head.appendChild(sb);
  }

  // 5) Direct fetch("data:...") resolves inline with 200 OK + content-type
  fetch("data:application/json;charset=utf-8,%7B%22fromDataFetch%22%3Atrue%7D")
    .then(async (r) => {
      window.__dataFetchStatus = r.status;
      window.__dataFetchCt = r.headers.get("content-type");
      window.__dataFetchBody = await r.json();
    })
    .catch((e) => { window.__dataFetchErr = String(e); });
</script>
</body>
</html>"#;

    let dyn_csp_deny = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self'">
</head>
<body>
<p>dyn-csp-one</p>
<script>
  const s = document.createElement('script');
  s.src = "data:text/javascript,window.__dynCspDenied = 'nope';";
  document.head.appendChild(s);
</script>
</body>
</html>"#;

    let dyn_csp_allow = r#"<!doctype html>
<html>
<head>
  <meta http-equiv="Content-Security-Policy" content="script-src 'self' data:">
</head>
<body>
<p>dyn-csp-two</p>
<script>
  const s = document.createElement('script');
  s.src = "data:text/javascript,window.__dynCspAllowed = 'yes';";
  document.head.appendChild(s);
</script>
</body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/r/rust/".to_string(),
        RouteResponse::html(Vec::new(), main_html),
    );
    routes.insert(
        "/dyn-csp-one".to_string(),
        RouteResponse::html(Vec::new(), dyn_csp_deny),
    );
    routes.insert(
        "/dyn-csp-two".to_string(),
        RouteResponse::html(Vec::new(), dyn_csp_allow),
    );
    let (base, recorded) = spawn_test_server(routes).await;

    let mut profile = presets::chrome_160_ru();
    profile.enforce_csp = true;

    let client = HttpClient::new(&profile).unwrap();
    let mut page = Page::navigate_with_client_state_and_budget(
        &format!("{base}/r/rust/"),
        profile.clone(),
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("dynamic data: script page should load");

    let summary = page
        .evaluate(
            "JSON.stringify({ url: window.__urlCheck, s1Src: window.__s1SrcProp, syncPct: window.__dynSyncPct, syncB64: window.__dynSyncB64, asyncDone: window.__dynAsyncDone, fetchStatus: window.__dataFetchStatus, fetchCt: window.__dataFetchCt, fetchBody: window.__dataFetchBody, fetchErr: window.__dataFetchErr })",
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(v["url"], "data:text/javascript,1");
    assert!(
        v["s1Src"].as_str().unwrap_or("").starts_with("data:"),
        "script.src must preserve data: scheme, got {:?}",
        v["s1Src"]
    );
    assert_eq!(v["syncPct"], "sync-ok");
    assert_eq!(v["syncB64"], 101);
    assert_eq!(v["asyncDone"], "async-ok");
    assert_eq!(v["fetchStatus"], 200);
    assert_eq!(v["fetchCt"], "application/json;charset=utf-8");
    assert_eq!(v["fetchBody"]["fromDataFetch"], true);
    assert!(v["fetchErr"].is_null(), "unexpected fetch error: {v}");

    let client_deny = HttpClient::new(&profile).unwrap();
    let mut page_deny = Page::navigate_with_client_state_and_budget(
        &format!("{base}/dyn-csp-one"),
        profile.clone(),
        client_deny,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .unwrap();
    assert_eq!(
        page_deny.evaluate("typeof window.__dynCspDenied").unwrap(),
        "undefined"
    );

    let client_allow = HttpClient::new(&profile).unwrap();
    let mut page_allow = Page::navigate_with_client_state_and_budget(
        &format!("{base}/dyn-csp-two"),
        profile,
        client_allow,
        None,
        1,
        Some(Duration::from_secs(10)),
    )
    .await
    .unwrap();
    assert_eq!(
        page_allow.evaluate("window.__dynCspAllowed").unwrap(),
        "yes"
    );

    let reqs = recorded.lock().unwrap();
    let paths: Vec<&str> = reqs.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/r/rust/", "/dyn-csp-one", "/dyn-csp-two"],
        "dynamic data: and non-HTTP scripts/fetches must NEVER hit HTTP; saw {paths:?}"
    );
}

#[tokio::test]
async fn navigate_with_budget_survives_recurring_interval_and_recursive_timeout() {
    let interval_only_html = r#"<!doctype html>
<html>
<head><title>Interval Hydrated</title></head>
<body>
  <h1 id="title">ready</h1>
  <script>
    window.__ivCount = 0;
    setInterval(() => { window.__ivCount++; }, 50);
  </script>
</body>
</html>"#;

    let recurring_both_html = r#"<!doctype html>
<html>
<head><title>Recurring Timers Hydrated</title></head>
<body>
  <h1 id="title">hydrated-ok</h1>
  <script>
    window.__ivCount = 0;
    window.__toCount = 0;
    setInterval(() => { window.__ivCount++; }, 50);
    function poll() {
      window.__toCount++;
      setTimeout(poll, 100);
    }
    setTimeout(poll, 100);
  </script>
</body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/interval-only".to_string(),
        RouteResponse::html(Vec::new(), interval_only_html),
    );
    routes.insert(
        "/recurring-both".to_string(),
        RouteResponse::html(Vec::new(), recurring_both_html),
    );
    let (base, _) = spawn_test_server(routes).await;

    let profile = presets::chrome_160_ru();

    // 1. A short `<2000ms` setInterval alone fires at least once, then unrefs
    //    subsequent ticks so `run_until_idle` settles promptly without waiting
    //    for the 8s drain cap.
    let client1 = HttpClient::new(&profile).unwrap();
    let t0 = Instant::now();
    let mut page1 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/interval-only"),
        profile.clone(),
        client1,
        None,
        1,
        Some(Duration::from_secs(15)),
    )
    .await
    .expect("setInterval-only page must settle cleanly under explicit budget");
    let elapsed1 = t0.elapsed();
    assert!(
        elapsed1 < Duration::from_secs(4),
        "setInterval-only page should settle fast after first tick, took {elapsed1:?}"
    );
    let iv1: u64 = page1
        .evaluate("String(window.__ivCount || 0)")
        .unwrap()
        .parse()
        .unwrap();
    assert!(iv1 >= 1, "setInterval must fire at least once; got {iv1}");

    // 2. Even with BOTH `setInterval(50)` AND a never-ending recursive
    //    `setTimeout(poll, 100)`, explicit-budget drain caps at <=8s and
    //    reserves 500ms headroom so `build_drain` (8s) + `iter=0` drain never
    //    exhausts the 15s caller budget — returning hydrated 200 OK instead of
    //    timing out with `navigation_timeout`.
    let client2 = HttpClient::new(&profile).unwrap();
    let t1 = Instant::now();
    let mut page2 = Page::navigate_with_client_state_and_budget(
        &format!("{base}/recurring-both"),
        profile,
        client2,
        None,
        1,
        Some(Duration::from_secs(15)),
    )
    .await
    .expect("page with recurring interval + recursive timeout must return hydrated OK");
    let elapsed2 = t1.elapsed();
    assert!(
        elapsed2 < Duration::from_secs(15),
        "capped explicit drain must finish with headroom before 15s budget, took {elapsed2:?}"
    );
    assert_eq!(page2.title(), "Recurring Timers Hydrated");
    let iv2: u64 = page2
        .evaluate("String(window.__ivCount || 0)")
        .unwrap()
        .parse()
        .unwrap();
    let to2: u64 = page2
        .evaluate("String(window.__toCount || 0)")
        .unwrap()
        .parse()
        .unwrap();
    assert!(iv2 >= 1, "setInterval must fire at least once; got {iv2}");
    assert!(
        to2 >= 1,
        "recursive setTimeout must fire at least once; got {to2}"
    );
}
