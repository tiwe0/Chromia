//! Smoke tests for the real Web Worker implementation.
//!
//! Run: cargo test -p js_runtime --test worker -- --test-threads=1 --nocapture

use chromia::js_runtime::BrowserJsRuntime;
use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn drive_runtime(code: &str, wait_ms: u64) -> String {
    let dom = chromia::html_parser::parse_html(
        "<html><head></head><body><div id=\"out\"></div></body></html>",
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        let mut runtime = BrowserJsRuntime::new(dom);
        runtime.execute_script(code, None).unwrap();
        // Drive the event loop with a bounded timeout, allowing setInterval
        // polling (Worker uses 5 ms poll) time to deliver the reply.
        let deadline = std::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let remaining = deadline - std::time::Instant::now();
            let tick = remaining.min(Duration::from_millis(50));
            let fut = Box::pin(runtime.run_event_loop());
            let _ = tokio::time::timeout(tick, fut).await;
            // Check if we got an answer yet.
            if let Ok(val) =
                runtime.execute_script("document.querySelector('#out').textContent || ''", None)
                && !val.is_empty()
            {
                return val;
            }
        }
        runtime
            .execute_script("document.querySelector('#out').textContent || ''", None)
            .unwrap_or_default()
    })
}

#[test]
fn worker_echo_round_trip() {
    let code = r#"
        const src = `
            self.onmessage = function(e) {
                self.postMessage('echo:' + e.data);
            };
        `;
        const blob = new Blob([src], { type: 'text/javascript' });
        const url = URL.createObjectURL(blob);
        const w = new Worker(url);
        w.onmessage = function(e) {
            document.querySelector('#out').textContent = e.data;
            w.terminate();
        };
        setTimeout(() => w.postMessage('hello'), 20);
    "#;
    let out = drive_runtime(code, 2000);
    assert_eq!(out, "echo:hello", "worker should echo 'echo:hello'");
}

#[test]
fn worker_addeventlistener_roundtrip() {
    let code = r#"
        const src = `
            self.addEventListener('message', function(e) {
                self.postMessage({ type: 'reply', n: e.data.n + 1 });
            });
        `;
        const blob = new Blob([src], { type: 'text/javascript' });
        const url = URL.createObjectURL(blob);
        const w = new Worker(url);
        w.addEventListener('message', function(e) {
            document.querySelector('#out').textContent = JSON.stringify(e.data);
            w.terminate();
        });
        setTimeout(() => w.postMessage({ n: 41 }), 20);
    "#;
    let out = drive_runtime(code, 2000);
    assert_eq!(out, "{\"type\":\"reply\",\"n\":42}");
}

/// `self.location` must be populated from the URL the
/// worker was constructed with. Recaptcha enterprise's webworker reads
/// `self.location.origin` to verify it was loaded from a trusted
/// recaptcha.net URL; an undefined/missing location bails the token flow.
///
/// Uses a blob: URL so the worker source is deterministic across runs;
/// the `URL.createObjectURL` registers a real `blob:` scheme URL, which
/// `op_worker_self_url` echoes back, and `new URL(blob:…)` parses it
/// into origin/protocol/etc.
#[test]
fn worker_self_location_populated_from_construction_url() {
    let code = r#"
        const src = `
            self.onmessage = function(e) {
                self.postMessage(JSON.stringify({
                    has_location: typeof self.location === 'object' && self.location !== null,
                    href: self.location && self.location.href,
                    protocol: self.location && self.location.protocol,
                    origin: self.location && self.location.origin,
                    toString_works: self.location && (self.location + '') === self.location.href,
                }));
            };
        `;
        const blob = new Blob([src], { type: 'text/javascript' });
        const url = URL.createObjectURL(blob);
        const w = new Worker(url);
        w.onmessage = function(e) {
            document.querySelector('#out').textContent = e.data;
            w.terminate();
        };
        setTimeout(() => w.postMessage('go'), 20);
    "#;
    let out = drive_runtime(code, 2000);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("invalid JSON: {e}; raw={out}"));
    assert_eq!(v["has_location"], true, "self.location must exist: {out}");
    assert!(
        v["href"].as_str().unwrap_or("").starts_with("blob:"),
        "href must echo the blob: URL: {out}"
    );
    // Load-bearing for recaptcha-class probes: location.toString() === href.
    assert_eq!(
        v["toString_works"], true,
        "location toString must equal href: {out}"
    );
    // vNext/10 URL polyfill blob: fix — real Chrome on a blob:null/uuid URL
    // returns `.protocol === "blob:"` and `.origin === "null"`. Pre-fix
    // the polyfill emitted "" for protocol; post-fix it matches Chrome.
    assert_eq!(
        v["protocol"], "blob:",
        "blob: URL must report protocol=\"blob:\": {out}"
    );
    assert_eq!(
        v["origin"], "null",
        "blob: URL must report origin=\"null\": {out}"
    );
}

fn spawn_worker_fixture_server(entries: &[(&str, &str, &str)]) -> String {
    let routes: HashMap<String, (String, String)> = entries
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), ((*ct).to_string(), (*b).to_string())))
        .collect();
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
                let routes = Arc::clone(&routes);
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
                        .unwrap_or("/");
                    let resp = match routes.get(path) {
                        Some((ct, body)) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        None => {
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_string()
                        }
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });
    rx.recv().expect("worker fixture server startup")
}

#[tokio::test]
async fn worker_global_scope_navigator_and_location_interfaces() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://worker-scope.example/app/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let script = r#"(() => {
        globalThis.__wRes = null;
        const src = `
            function errName(fn) { try { fn(); return 'OK'; } catch (e) { return e.name; } }
            const navProto = Object.getPrototypeOf(navigator);
            const locProto = Object.getPrototypeOf(location);
            self.postMessage({
                isWGS: self instanceof WorkerGlobalScope,
                isDWGS: self instanceof DedicatedWorkerGlobalScope,
                isET: self instanceof EventTarget,
                hasShared: typeof SharedWorkerGlobalScope,
                tagSelf: Object.prototype.toString.call(self),
                navInstance: navigator instanceof WorkerNavigator,
                navCtorName: navProto.constructor.name,
                navNative: WorkerNavigator.toString().includes('[native code]'),
                navOwnCount: Object.getOwnPropertyNames(navigator).length,
                navBrandCheck: errName(() => Object.getOwnPropertyDescriptor(WorkerNavigator.prototype, 'userAgent').get.call({})),
                navIllegalCtor: errName(() => new WorkerNavigator()),
                uaMatches: typeof navigator.userAgent === 'string' && navigator.userAgent.includes('Chrome/160'),
                locInstance: location instanceof WorkerLocation,
                locCtorName: locProto.constructor.name,
                locOwnCount: Object.getOwnPropertyNames(location).length,
                hasClose: typeof self.close === 'function',
                workerName: self.name,
                dwgsNameGetterName: Object.getOwnPropertyDescriptor(DedicatedWorkerGlobalScope.prototype, 'name').get.name,
                dwgsNameGetterNative: Object.getOwnPropertyDescriptor(DedicatedWorkerGlobalScope.prototype, 'name').get.toString().includes('[native code]'),
                dwgsNameBrandCheck: errName(() => Object.getOwnPropertyDescriptor(DedicatedWorkerGlobalScope.prototype, 'name').get.call({})),
            });
        `;
        const url = URL.createObjectURL(new Blob([src], { type: 'application/javascript' }));
        const w = new Worker(url, { name: 'probe-worker' });
        w.onmessage = (e) => {
            globalThis.__wRes = JSON.stringify(e.data);
            w.terminate();
        };
    })()"#;

    page.evaluate_async(script, Duration::from_secs(5))
        .await
        .expect("run worker test");
    // Poll briefly for worker thread reply if evaluate_async returned on microtask idle.
    let mut raw = String::new();
    for _ in 0..40 {
        raw = page.evaluate("globalThis.__wRes || ''").unwrap_or_default();
        if !raw.is_empty() {
            break;
        }
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(50))
            .await;
    }
    assert!(!raw.is_empty(), "worker never replied");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(v["isWGS"], true, "{v}");
    assert_eq!(v["isDWGS"], true, "{v}");
    assert_eq!(v["isET"], true, "{v}");
    assert_eq!(v["hasShared"], "undefined", "{v}");
    assert_eq!(v["tagSelf"], "[object DedicatedWorkerGlobalScope]", "{v}");
    assert_eq!(v["navInstance"], true, "{v}");
    assert_eq!(v["navCtorName"], "WorkerNavigator", "{v}");
    assert_eq!(v["navNative"], true, "{v}");
    assert_eq!(v["navOwnCount"], 0, "{v}");
    assert_eq!(v["navBrandCheck"], "TypeError", "{v}");
    assert_eq!(v["navIllegalCtor"], "TypeError", "{v}");
    assert_eq!(v["uaMatches"], true, "{v}");
    assert_eq!(v["locInstance"], true, "{v}");
    assert_eq!(v["locCtorName"], "WorkerLocation", "{v}");
    assert_eq!(v["locOwnCount"], 0, "{v}");
    assert_eq!(v["hasClose"], true, "{v}");
    assert_eq!(v["workerName"], "probe-worker", "{v}");
    assert_eq!(v["dwgsNameGetterName"], "get name", "{v}");
    assert_eq!(v["dwgsNameGetterNative"], true, "{v}");
    assert_eq!(v["dwgsNameBrandCheck"], "TypeError", "{v}");
}

#[tokio::test]
async fn worker_name_no_shared_spoof_and_coercion() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://worker-spoof.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let script = r#"(() => {
        globalThis.__spoofRes = null;
        globalThis.__numRes = null;
        const src = `
            const desc = Object.getOwnPropertyDescriptor(DedicatedWorkerGlobalScope.prototype, 'name');
            self.postMessage({
                isDWGS: self instanceof DedicatedWorkerGlobalScope,
                hasShared: typeof SharedWorkerGlobalScope,
                hasPost: typeof self.postMessage === 'function',
                name: self.name,
                getterName: desc && desc.get && desc.get.name,
            });
        `;
        const url = URL.createObjectURL(new Blob([src], { type: 'application/javascript' }));
        const w1 = new Worker(url, { name: '\0shared:spoof' });
        w1.onmessage = (e) => { globalThis.__spoofRes = JSON.stringify(e.data); w1.terminate(); };
        const w2 = new Worker(url, { name: 123 });
        w2.onmessage = (e) => { globalThis.__numRes = JSON.stringify(e.data); w2.terminate(); };
    })()"#;

    page.evaluate_async(script, Duration::from_secs(5))
        .await
        .expect("run spoof/coercion worker test");
    let mut raw1 = String::new();
    let mut raw2 = String::new();
    for _ in 0..40 {
        raw1 = page
            .evaluate("globalThis.__spoofRes || ''")
            .unwrap_or_default();
        raw2 = page
            .evaluate("globalThis.__numRes || ''")
            .unwrap_or_default();
        if !raw1.is_empty() && !raw2.is_empty() {
            break;
        }
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(50))
            .await;
    }
    let v1: serde_json::Value = serde_json::from_str(&raw1).expect("valid spoof JSON");
    assert_eq!(v1["isDWGS"], true, "{v1}");
    assert_eq!(v1["hasShared"], "undefined", "{v1}");
    assert_eq!(v1["hasPost"], true, "{v1}");
    assert_eq!(v1["name"], "\0shared:spoof", "{v1}");
    assert_eq!(v1["getterName"], "get name", "{v1}");

    let v2: serde_json::Value = serde_json::from_str(&raw2).expect("valid num JSON");
    assert_eq!(v2["isDWGS"], true, "{v2}");
    assert_eq!(v2["name"], "123", "{v2}");
    assert_eq!(v2["getterName"], "get name", "{v2}");
}

#[tokio::test]
async fn worker_relative_http_url_no_deadlock_and_location() {
    let html = r#"<!DOCTYPE html>
<html><body>
<script>
    window.__relRes = null;
    const w = new Worker('./sub/worker.js');
    w.onmessage = (e) => {
        window.__relRes = JSON.stringify(e.data);
        w.terminate();
    };
    w.onerror = (e) => {
        window.__relRes = JSON.stringify({ err: e.message || String(e) });
        w.terminate();
    };
</script>
</body></html>"#;
    let worker_js = r#"
        importScripts('./helper.js');
        self.postMessage({
            href: self.location.href,
            pathname: self.location.pathname,
            isWorker: !self.document && !!self.WorkerGlobalScope,
            ua: navigator.userAgent,
            helper: self.__helperLoaded,
        });
    "#;
    let helper_js = "self.__helperLoaded = 'rel-helper-ok';";
    let base = spawn_worker_fixture_server(&[
        ("/app/page.html", "text/html; charset=utf-8", html),
        (
            "/app/sub/worker.js",
            "application/javascript; charset=utf-8",
            worker_js,
        ),
        (
            "/app/sub/helper.js",
            "application/javascript; charset=utf-8",
            helper_js,
        ),
    ]);

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();
    let wait = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: Some("Boolean(window.__relRes)".to_string()),
        wait_for_network_idle_ms: None,
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/app/page.html"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(8)),
        Some(&wait),
    )
    .await
    .expect("navigate worker fixture");

    let raw = page.evaluate("window.__relRes || ''").unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad json {e}: {raw}"));
    assert_eq!(v["href"], format!("{base}/app/sub/worker.js"), "{v}");
    assert_eq!(v["pathname"], "/app/sub/worker.js", "{v}");
    assert_eq!(v["isWorker"], true, "{v}");
    assert_eq!(v["helper"], "rel-helper-ok", "{v}");
    assert!(
        v["ua"].as_str().unwrap_or("").contains("Chrome/160"),
        "worker UA should match profile: {v}"
    );
}

#[tokio::test]
async fn shared_worker_onconnect_and_port_roundtrip() {
    let html = r#"<!DOCTYPE html>
<html><body>
<script>
    window.__swRes = null;
    const sw = new SharedWorker('./sw.js', { name: 'shared-demo' });
    sw.port.start();
    sw.port.onmessage = (e) => {
        window.__swRes = JSON.stringify(e.data);
        sw.port.close();
    };
    sw.port.postMessage('ping-shared');
</script>
</body></html>"#;
    let sw_js = r#"
        self.addEventListener('connect', (e) => {
            const port = e.ports[0];
            port.onmessage = (ev) => {
                const nameDesc = Object.getOwnPropertyDescriptor(SharedWorkerGlobalScope.prototype, 'name');
                let brandErr = 'OK';
                try { nameDesc.get.call({}); } catch (err) { brandErr = err.name; }
                port.postMessage({
                    reply: 'pong:' + ev.data,
                    scopeTag: Object.prototype.toString.call(self),
                    isShared: self instanceof SharedWorkerGlobalScope,
                    isWGS: self instanceof WorkerGlobalScope,
                    isMessagePort: port instanceof MessagePort,
                    hasDedicated: typeof DedicatedWorkerGlobalScope,
                    name: self.name,
                    nameGetterName: nameDesc && nameDesc.get && nameDesc.get.name,
                    nameGetterNative: !!(nameDesc && nameDesc.get && nameDesc.get.toString().includes('[native code]')),
                    nameBrandCheck: brandErr,
                    pathname: self.location.pathname,
                });
            };
            port.start();
        });
    "#;
    let base = spawn_worker_fixture_server(&[
        ("/index.html", "text/html; charset=utf-8", html),
        ("/sw.js", "application/javascript; charset=utf-8", sw_js),
    ]);

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();
    let wait = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: Some("Boolean(window.__swRes)".to_string()),
        wait_for_network_idle_ms: None,
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/index.html"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(8)),
        Some(&wait),
    )
    .await
    .expect("navigate shared worker fixture");

    let raw = page.evaluate("window.__swRes || ''").unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad json {e}: {raw}"));
    assert_eq!(v["reply"], "pong:ping-shared", "{v}");
    assert_eq!(v["scopeTag"], "[object SharedWorkerGlobalScope]", "{v}");
    assert_eq!(v["isShared"], true, "{v}");
    assert_eq!(v["isWGS"], true, "{v}");
    assert_eq!(v["isMessagePort"], true, "{v}");
    assert_eq!(v["hasDedicated"], "undefined", "{v}");
    assert_eq!(v["name"], "shared-demo", "{v}");
    assert_eq!(v["nameGetterName"], "get name", "{v}");
    assert_eq!(v["nameGetterNative"], true, "{v}");
    assert_eq!(v["nameBrandCheck"], "TypeError", "{v}");
    assert_eq!(v["pathname"], "/sw.js", "{v}");
}

#[tokio::test]
async fn idle_unclosed_worker_and_shared_worker_do_not_pin_event_loop() {
    let html = r#"<!DOCTYPE html>
<html><body>
<div id="status">mounted</div>
<script>
    const idleW = new Worker(URL.createObjectURL(
        new Blob(['self.onmessage = (e) => self.postMessage("w:" + e.data);'], { type: 'text/javascript' })
    ));
    const idleSW = new SharedWorker(URL.createObjectURL(
        new Blob(['self.onconnect = (e) => { const p = e.ports[0]; p.onmessage = (ev) => p.postMessage("sw:" + ev.data); p.start(); };'], { type: 'text/javascript' })
    ));
    idleSW.port.start();
    window.__idleW = idleW;
    window.__idleSW = idleSW;
    window.__lateReplies = [];
    idleW.onmessage = (e) => window.__lateReplies.push(e.data);
    idleSW.port.onmessage = (e) => window.__lateReplies.push(e.data);
</script>
</body></html>"#;

    let started = std::time::Instant::now();
    let mut page = tokio::time::timeout(
        Duration::from_secs(4),
        Page::from_html(html, Some(presets::chrome_160_windows())),
    )
    .await
    .expect("Page::from_html must not time out with idle unclosed Worker + SharedWorker")
    .expect("Page::from_html succeeded");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "idle workers pinned Page::from_html for {elapsed:?}"
    );
    assert_eq!(
        page.evaluate("document.getElementById('status').textContent")
            .unwrap(),
        "mounted"
    );

    // Even after both background awaits have been unref'ed, posting a late
    // message must still be delivered cleanly when the event loop drains.
    page.evaluate(
        "window.__idleW.postMessage('late1'); window.__idleSW.port.postMessage('late2');",
    )
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut replies = String::new();
    while std::time::Instant::now() < deadline {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(80))
            .await;
        replies = page
            .evaluate("JSON.stringify(window.__lateReplies.slice().sort())")
            .unwrap();
        if replies == r#"["sw:late2","w:late1"]"# {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        replies, r#"["sw:late2","w:late1"]"#,
        "unref'ed workers must still deliver late replies"
    );
}
