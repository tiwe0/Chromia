//! Zero-footprint production & debug stealth regression tests (Claim #5a) and
//! React error #327 event-loop boundary parity tests (Claim #5b).
//!
//! Verifies:
//! 1. Zero non-standard string OR symbol properties on `window` / `globalThis`
//!    after `Page::from_html`, live HTTP `Page::navigate`, and warm reuse
//!    `Page::navigate_warm` — under BOTH default and `--features debug` builds.
//! 2. Unpatched native `Document.prototype.cookie`, `fetch`,
//!    `XMLHttpRequest.prototype.{open,send}` (`[native code]`, zero own symbols),
//!    `window.onerror === null`, and zero `[INSTRUMENT]` pollution in Rust
//!    `script_errors_snapshot()` when reading `document.cookie`.
//! 3. Under `--features debug`, `Page::diagnostics()` still captures real
//!    `script_errors`, `fetch_log`, and `cookie_writes` purely from Rust
//!    `OpState` (`InternalPageState`) while `window` stays 100% clean.
//! 4. React #327 event-loop invariants:
//!    - `ResizeObserver` & `IntersectionObserver` `.observe()` fire in a
//!      macrotask, never in the immediate `Promise.resolve()` microtask.
//!    - Same-window `window.postMessage` fires in a macrotask, never in the
//!      immediate microtask.
//!    - Multi-hop `MessageChannel` scheduler chains keep `run_until_idle` alive
//!      to completion.
//!    - Short-circuit `<script>` error/load events never execute synchronously
//!      inside `appendChild()`.
//!    - Redundant `el.focus()` does not re-fire `focus`, and switching focus
//!      fires `blur` on the previous `activeElement`.

use std::net::SocketAddr;
use std::time::Duration;

use chromia::Page;
use chromia::net::HttpClient;
use chromia::stealth::presets;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const STEALTH_AUDIT_JS: &str = r#"(() => {
  const forbiddenNames = [
    '_chromia', '__chromia', '__scriptErrors', '__fetchLog', '__cookieWrites',
    '__jsCookies', '__markGlobalsBaseline', '__resetPageGlobals',
    '__cancelAllListeners', '__resetDomRegistries', '__bgSetTimeout',
    '__cancelAllTimers', '__exportIndexedDB', '__importIndexedDB',
    '__bo_input_events', '__keepLongTimersRefed', '__drainCspViolations',
    '__pendingNavigation', '__bo_mark_trusted', 'Deno',
  ];

  const ownKeys = Reflect.ownKeys(window);
  const strKeys = ownKeys.filter((k) => typeof k === 'string');
  const symKeys = ownKeys.filter((k) => typeof k === 'symbol');

  const leakedForbidden = forbiddenNames.filter((k) => k in window || strKeys.includes(k));
  const leakedPrefix = strKeys.filter(
    (k) => k.startsWith('__bo_') || k.startsWith('__chromia') || k.startsWith('_chromia')
  );
  const leakedSymbols = symKeys
    .map((s) => Symbol.keyFor(s) || String(s))
    .filter((desc) => desc.includes('chromia') || desc.includes('__bo_'));

  const cookieDesc = Object.getOwnPropertyDescriptor(Document.prototype, 'cookie');
  const cookieGetStr = cookieDesc && cookieDesc.get ? Function.prototype.toString.call(cookieDesc.get) : '';
  const cookieSetStr = cookieDesc && cookieDesc.set ? Function.prototype.toString.call(cookieDesc.set) : '';

  const fetchStr = Function.prototype.toString.call(window.fetch);
  const xhrOpenStr = Function.prototype.toString.call(XMLHttpRequest.prototype.open);
  const xhrSendStr = Function.prototype.toString.call(XMLHttpRequest.prototype.send);

  const fnOwnSymbols = {
    fetch: Object.getOwnPropertySymbols(window.fetch).length,
    xhrOpen: Object.getOwnPropertySymbols(XMLHttpRequest.prototype.open).length,
    xhrSend: Object.getOwnPropertySymbols(XMLHttpRequest.prototype.send).length,
    cookieGet: cookieDesc && cookieDesc.get ? Object.getOwnPropertySymbols(cookieDesc.get).length : -1,
    cookieSet: cookieDesc && cookieDesc.set ? Object.getOwnPropertySymbols(cookieDesc.set).length : -1,
  };

  return JSON.stringify({
    leakedForbidden,
    leakedPrefix,
    leakedSymbols,
    cookieGetNative: cookieGetStr.includes('[native code]') && !cookieGetStr.includes('INSTRUMENT'),
    cookieSetNative: cookieSetStr.includes('[native code]') && !cookieSetStr.includes('INSTRUMENT'),
    onerrorUnpatched: window.onerror === null || window.onerror === undefined,
    onunhandledrejectionUnpatched:
      window.onunhandledrejection === null || window.onunhandledrejection === undefined,
    typeofOnerror: typeof window.onerror,
    fetchNative: fetchStr.includes('[native code]'),
    xhrOpenNative: xhrOpenStr.includes('[native code]'),
    xhrSendNative: xhrSendStr.includes('[native code]'),
    fnOwnSymbols,
  });
})()"#;

fn assert_zero_footprint(page: &mut Page, label: &str) {
    let raw = page
        .evaluate(STEALTH_AUDIT_JS)
        .unwrap_or_else(|e| panic!("{label}: stealth audit JS failed: {e}"));
    let v: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("{label}: invalid stealth audit JSON ({e}): {raw}"));

    assert_eq!(
        v["leakedForbidden"],
        serde_json::json!([]),
        "{label}: leaked forbidden globals: {v}"
    );
    assert_eq!(
        v["leakedPrefix"],
        serde_json::json!([]),
        "{label}: leaked prefixed internal globals: {v}"
    );
    assert_eq!(
        v["leakedSymbols"],
        serde_json::json!([]),
        "{label}: leaked internal symbols on window: {v}"
    );
    assert_eq!(
        v["cookieGetNative"], true,
        "{label}: Document.prototype.cookie getter must be native: {v}"
    );
    assert_eq!(
        v["cookieSetNative"], true,
        "{label}: Document.prototype.cookie setter must be native: {v}"
    );
    assert_eq!(
        v["onerrorUnpatched"], true,
        "{label}: window.onerror must stay null/undefined (never patched): {v}"
    );
    assert_eq!(
        v["onunhandledrejectionUnpatched"], true,
        "{label}: window.onunhandledrejection must stay null/undefined (never patched): {v}"
    );
    assert_eq!(
        v["fetchNative"], true,
        "{label}: window.fetch must be native: {v}"
    );
    assert_eq!(
        v["xhrOpenNative"], true,
        "{label}: XMLHttpRequest.prototype.open must be native: {v}"
    );
    assert_eq!(
        v["xhrSendNative"], true,
        "{label}: XMLHttpRequest.prototype.send must be native: {v}"
    );
    assert_eq!(
        v["fnOwnSymbols"],
        serde_json::json!({
            "fetch": 0,
            "xhrOpen": 0,
            "xhrSend": 0,
            "cookieGet": 0,
            "cookieSet": 0,
        }),
        "{label}: native functions must have zero own symbols: {v}"
    );
}

async fn spawn_local_stealth_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local stealth test server");
    let addr = listener.local_addr().expect("local_addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (ct, body) = match path {
                    "/api/ping" => ("application/json", r#"{"ok":true}"#.to_string()),
                    "/page-a" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head><title>Stealth Page A</title></head>
<body>
  <div id="app">Page A</div>
  <script>
    document.cookie = 'session_a=alpha; path=/';
    for (let i = 0; i < 20; i++) { void document.cookie; }
    fetch('/api/ping');
  </script>
  <script>
    throw new Error('real-page-a-error');
  </script>
</body>
</html>"#
                            .to_string(),
                    ),
                    "/page-b" => (
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head><title>Stealth Page B</title></head>
<body>
  <div id="app">Page B</div>
  <script>
    for (let i = 0; i < 10; i++) { void document.cookie; }
  </script>
</body>
</html>"#
                            .to_string(),
                    ),
                    _ => (
                        "text/html; charset=utf-8",
                        "<!doctype html><html><body>ok</body></html>".to_string(),
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

#[tokio::test]
async fn zero_footprint_stealth_across_from_html_navigate_and_warm_reuse() {
    let (addr, srv) = spawn_local_stealth_server().await;

    // 1. Page::from_html
    let mut from_html_page = Box::pin(Page::from_html(
        "<!doctype html><html><body><p>Hello</p><script>for (let i = 0; i < 10; i++) { void document.cookie; }</script></body></html>",
        Some(presets::chrome_160_windows()),
    ))
    .await
    .expect("from_html");
    assert_zero_footprint(&mut from_html_page, "Page::from_html");
    let fh_errors = from_html_page
        .event_loop()
        .runtime_mut()
        .script_errors_snapshot();
    assert!(
        fh_errors.iter().all(|e| !e.contains("[INSTRUMENT]")),
        "reading document.cookie must not emit [INSTRUMENT] entries: {fh_errors:?}"
    );
    drop(from_html_page);

    // 2. Live HTTP Page::navigate (isolated client, hermetic local server)
    let url_a = format!("http://{addr}/page-a");
    let profile = presets::chrome_160_windows();
    let client = HttpClient::new(&profile).expect("http client");
    let mut page = Page::navigate_with_client_state_and_budget(
        &url_a,
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("navigate page-a");
    assert_zero_footprint(&mut page, "Page::navigate(page-a)");

    // Repeated cookie reads must NEVER add `[INSTRUMENT]` entries.
    page.evaluate("for (let i = 0; i < 20; i++) { void document.cookie; } 'ok'")
        .expect("read document.cookie");
    let rt_errors = page.event_loop().runtime_mut().script_errors_snapshot();
    assert!(
        rt_errors.iter().all(|e| !e.contains("[INSTRUMENT]")),
        "document.cookie reads polluted script_errors_snapshot: {rt_errors:?}"
    );
    let rt_fetches = page.event_loop().runtime_mut().fetch_log_snapshot();
    assert!(
        rt_fetches.iter().any(|f| f.url.contains("/api/ping")),
        "expected /api/ping recorded in Rust OpState fetch_log: {rt_fetches:?}"
    );
    let rt_cookie_writes = page.event_loop().runtime_mut().cookie_writes_snapshot();
    assert!(
        rt_cookie_writes
            .iter()
            .any(|c| c.value.contains("session_a=alpha")),
        "expected session_a=alpha recorded in Rust OpState cookie_writes: {rt_cookie_writes:?}"
    );

    // Under `--features debug`, `page.diagnostics()` reads purely from Rust OpState
    // while `window` remains 100% clean.
    #[cfg(feature = "debug")]
    {
        let diag = page.diagnostics(50);
        assert!(
            diag.script_errors
                .iter()
                .any(|e| e.contains("real-page-a-error")),
            "expected real-page-a-error in debug diagnostics: {:?}",
            diag.script_errors
        );
        assert!(
            diag.script_errors
                .iter()
                .all(|e| !e.contains("[INSTRUMENT]")),
            "debug diagnostics must contain zero [INSTRUMENT] entries: {:?}",
            diag.script_errors
        );
        assert!(
            diag.fetch_log.iter().any(|f| f.url.contains("/api/ping")),
            "expected /api/ping in debug diagnostics fetch_log: {:?}",
            diag.fetch_log
        );
        assert!(
            diag.cookie_writes
                .iter()
                .any(|c| c.contains("session_a=alpha")),
            "expected session_a=alpha in debug diagnostics cookie_writes: {:?}",
            diag.cookie_writes
        );
        assert_zero_footprint(&mut page, "after Page::diagnostics()");
    }

    // 3. Warm reuse (`Page::navigate_warm`) clears internal buffers & stays zero-footprint
    let url_b = format!("http://{addr}/page-b");
    Box::pin(page.navigate_warm(&url_b))
        .await
        .expect("navigate_warm page-b");
    assert_zero_footprint(&mut page, "Page::navigate_warm(page-b)");
    let warm_errors = page.event_loop().runtime_mut().script_errors_snapshot();
    assert!(
        warm_errors.is_empty(),
        "warm reuse must reset prior script_errors: {warm_errors:?}"
    );
    let warm_fetches = page.event_loop().runtime_mut().fetch_log_snapshot();
    assert!(
        warm_fetches.is_empty(),
        "warm reuse must reset prior fetch_log: {warm_fetches:?}"
    );

    srv.abort();
}

#[tokio::test]
async fn react327_observers_postmessage_messagechannel_script_and_focus_parity() {
    let html = r#"<!doctype html>
<html>
<head><title>Event Loop Parity</title></head>
<body>
  <div id="box" style="width: 120px; height: 60px;">Target</div>
  <input id="inp1" type="text" />
  <input id="inp2" type="text" />
  <script>
    const target = document.getElementById('box');

    // 1. ResizeObserver & IntersectionObserver fire in a macrotask, NOT immediate microtask
    window.obsOrder = [];
    const ro = new ResizeObserver(() => window.obsOrder.push('ro'));
    const io = new IntersectionObserver(() => window.obsOrder.push('io'));
    ro.observe(target);
    io.observe(target);
    Promise.resolve().then(() => window.obsOrder.push('microtask'));
    window.obsOrder.push('sync');

    // 2. Same-window window.postMessage fires in a macrotask, NOT immediate microtask
    window.pmOrder = [];
    window.addEventListener('message', (e) => {
      if (e.data === 'self-ping') window.pmOrder.push('message');
    });
    window.postMessage('self-ping', '*');
    Promise.resolve().then(() => window.pmOrder.push('microtask'));
    window.pmOrder.push('sync');

    // 3. Multi-hop MessageChannel scheduler chain (8 hops) keeps run_until_idle alive
    window.mcHops = 0;
    const mc = new MessageChannel();
    mc.port2.onmessage = (ev) => {
      window.mcHops = ev.data;
      if (ev.data < 8) mc.port1.postMessage(ev.data + 1);
    };
    mc.port1.postMessage(1);

    // 4. Short-circuit <script> error never executes synchronously inside appendChild()
    window.scriptOrder = [];
    const badScript = document.createElement('script');
    badScript.src = 'ftp://invalid.example/non-http.js';
    badScript.onerror = () => window.scriptOrder.push('script-error');
    badScript.onload = () => window.scriptOrder.push('script-load');
    document.head.appendChild(badScript);
    window.scriptOrder.push('after-append');

    // 5. Redundant focus() does not re-fire focus; moving focus fires blur on previous activeElement
    window.focusLog = [];
    const i1 = document.getElementById('inp1');
    const i2 = document.getElementById('inp2');
    i1.addEventListener('focus', () => window.focusLog.push('i1:focus'));
    i1.addEventListener('blur', () => window.focusLog.push('i1:blur'));
    i2.addEventListener('focus', () => window.focusLog.push('i2:focus'));
    i2.addEventListener('blur', () => window.focusLog.push('i2:blur'));

    i1.focus();
    i1.focus(); // redundant — must NOT re-fire i1:focus
    i2.focus(); // must fire i1:blur then i2:focus
    i2.focus(); // redundant — must NOT re-fire i2:focus
    i2.blur();  // must fire i2:blur once
    i2.blur();  // redundant — must NOT re-fire i2:blur
  </script>
</body>
</html>"#;

    let mut page = Box::pin(Page::from_html_with_url(
        html,
        "https://parity.example/",
        Some(presets::chrome_160_windows()),
    ))
    .await
    .expect("from_html_with_url");
    let _ = page
        .event_loop()
        .run_until_idle(Duration::from_secs(3))
        .await;

    let raw = page
        .evaluate(
            r#"JSON.stringify({
                obsOrder: window.obsOrder,
                pmOrder: window.pmOrder,
                mcHops: window.mcHops,
                scriptOrder: window.scriptOrder,
                focusLog: window.focusLog,
            })"#,
        )
        .expect("evaluate parity summary");
    let v: Value = serde_json::from_str(&raw).expect("valid JSON");

    // 1. Observers: sync -> microtask -> (ro & io in macrotask)
    let obs: Vec<String> = v["obsOrder"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        &obs[..2],
        &["sync", "microtask"],
        "ResizeObserver/IntersectionObserver must NOT run before microtask: {obs:?}"
    );
    assert!(
        obs.contains(&"ro".to_string()) && obs.contains(&"io".to_string()),
        "both ResizeObserver and IntersectionObserver callbacks must fire: {obs:?}"
    );

    // 2. window.postMessage: sync -> microtask -> message
    assert_eq!(
        v["pmOrder"],
        serde_json::json!(["sync", "microtask", "message"]),
        "same-window postMessage must deliver in a macrotask: {v}"
    );

    // 3. MessageChannel 8-hop scheduler chain ran to completion
    assert_eq!(
        v["mcHops"], 8,
        "MessageChannel multi-hop chain must keep run_until_idle alive: {v}"
    );

    // 4. Short-circuit <script> event runs AFTER appendChild returns
    let sc: Vec<String> = v["scriptOrder"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        sc.first().map(String::as_str),
        Some("after-append"),
        "short-circuit <script> error/load must not fire synchronously inside appendChild: {sc:?}"
    );
    assert!(
        sc.contains(&"script-error".to_string()),
        "deferred script error event should fire asynchronously: {sc:?}"
    );

    // 5. focus/blur deduplication and activeElement transition
    assert_eq!(
        v["focusLog"],
        serde_json::json!(["i1:focus", "i1:blur", "i2:focus", "i2:blur"]),
        "focus/blur sequence must deduplicate and blur previous activeElement: {v}"
    );
}

#[tokio::test]
async fn internal_macrotasks_are_isolated_from_clear_timeout_and_async_xhr_telemetry_is_complete() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind server");
    let addr = listener.local_addr().expect("local addr");
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind closed");
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);

    let server = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let (status, ctype, body) = if first_line.starts_with("POST /xhr-post ") {
                ("200 OK", "application/json", r#"{"saved":true}"#)
            } else {
                (
                    "200 OK",
                    "text/html; charset=utf-8",
                    r#"<!doctype html><html><body><div id="box">hi</div></body></html>"#,
                )
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new_isolated(&profile, None).expect("isolated client");
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let mut page = Box::pin(Page::navigate_with_client_state_and_budget(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
    ))
    .await
    .expect("navigate");

    let script = format!(
        r#"(function() {{
            // First user timer on a navigated page (even with humanizer & lifecycle
            // macrotasks having run) must start cleanly at ID 1.
            window.__firstTimerId = setTimeout(() => {{}}, 5000);
            clearTimeout(window.__firstTimerId);

            // Sweep clearTimeout across [-20..20] while internal browser macrotasks
            // (MessageChannel, window.postMessage, ResizeObserver) are queued.
            window.__mcDelivered = false;
            window.__pmDelivered = false;
            window.__roDelivered = false;

            const mc = new MessageChannel();
            mc.port2.onmessage = () => {{ window.__mcDelivered = true; }};
            mc.port1.postMessage('ping');

            window.addEventListener('message', (e) => {{
                if (e.data === 'pm-isolated') window.__pmDelivered = true;
            }});
            window.postMessage('pm-isolated', '*');

            const ro = new ResizeObserver(() => {{ window.__roDelivered = true; }});
            ro.observe(document.getElementById('box'));

            for (let i = -20; i <= 20; i++) clearTimeout(i);

            // Async XHR POST with body + failing async XHR (closed localhost port).
            window.__xhrPostDone = false;
            window.__xhrErrDone = false;
            const okXhr = new XMLHttpRequest();
            okXhr.open('POST', '/xhr-post', true);
            okXhr.onload = () => {{ window.__xhrPostDone = (okXhr.status === 200); }};
            okXhr.send('payload=1');

            const errXhr = new XMLHttpRequest();
            errXhr.open('GET', 'http://127.0.0.1:{closed_port}/fail', true);
            errXhr.onerror = () => {{ window.__xhrErrDone = true; }};
            errXhr.send();
        }})();"#
    );
    page.evaluate(&script).expect("run isolation & xhr script");
    let _ = page
        .event_loop()
        .run_until_idle(Duration::from_secs(5))
        .await;

    let raw = page
        .evaluate(
            r#"JSON.stringify({
                firstTimerId: window.__firstTimerId,
                mc: window.__mcDelivered,
                pm: window.__pmDelivered,
                ro: window.__roDelivered,
                postDone: window.__xhrPostDone,
                errDone: window.__xhrErrDone,
            })"#,
        )
        .expect("read outcomes");
    let v: Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(
        v["firstTimerId"], 1,
        "internal browser macrotasks must not shift user setTimeout IDs past 1: {v}"
    );
    assert_eq!(
        v["mc"], true,
        "clearTimeout sweep must not kill MessageChannel: {v}"
    );
    assert_eq!(
        v["pm"], true,
        "clearTimeout sweep must not kill window.postMessage: {v}"
    );
    assert_eq!(
        v["ro"], true,
        "clearTimeout sweep must not kill ResizeObserver: {v}"
    );
    assert_eq!(v["postDone"], true, "async XHR POST must succeed: {v}");
    assert_eq!(
        v["errDone"], true,
        "failing async XHR must trigger onerror: {v}"
    );

    let fetch_log = page.event_loop().runtime_mut().fetch_log_snapshot();
    let post_entry = fetch_log
        .iter()
        .find(|e| e.source == "xhr" && e.method == "POST" && e.url.ends_with("/xhr-post"))
        .unwrap_or_else(|| panic!("missing async XHR POST entry in fetch_log: {fetch_log:?}"));
    assert!(
        post_entry.has_body,
        "async XHR POST must record has_body == true: {post_entry:?}"
    );
    assert_eq!(post_entry.status, Some(200));

    let err_entry = fetch_log
        .iter()
        .find(|e| e.source == "xhr" && e.url.contains(&format!(":{closed_port}/fail")))
        .unwrap_or_else(|| panic!("missing failing async XHR entry in fetch_log: {fetch_log:?}"));
    assert_eq!(err_entry.ok, Some(false));
    assert!(
        err_entry.error.as_deref().is_some_and(|m| !m.is_empty()),
        "failing async XHR must record non-empty error string: {err_entry:?}"
    );

    server.abort();
}
