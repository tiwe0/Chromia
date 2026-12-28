//! Local Chrome 148 differential parity test for Wave 5 (all 31 native
//! interfaces + 13 global functions + `console` across Secure Window and
//! DedicatedWorker).

use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn spawn_fixture_server(routes: &[(&str, &str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
    let addr = listener.local_addr().expect("local addr");
    let map: Vec<(String, String, String)> = routes
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), (*ct).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let map = map.clone();
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, ct, body) = map
                    .iter()
                    .find(|(p, _, _)| p == path)
                    .map(|(_, ct, b)| ("200 OK", ct.as_str(), b.as_str()))
                    .unwrap_or(("404 Not Found", "text/plain", "not found"));
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    format!("http://{addr}")
}

async fn dump_chrome_dom(chrome: &str, url: &str, tag: &str) -> String {
    let profile_dir = std::env::temp_dir().join(format!("bo_w5_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
    let args = vec![
        "--headless=new".to_string(),
        "--no-sandbox".to_string(),
        "--disable-gpu".to_string(),
        "--disable-dev-shm-usage".to_string(),
        "--no-proxy-server".to_string(),
        "--mute-audio".to_string(),
        "--no-first-run".to_string(),
        "--disable-extensions".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-default-apps".to_string(),
        user_data_arg,
        "--virtual-time-budget=5000".to_string(),
        "--dump-dom".to_string(),
        url.to_string(),
    ];
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(chrome)
            .kill_on_drop(true)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(&args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .unwrap_or_else(|_| panic!("local google-chrome ({tag}) timed out"))
        .expect("spawn local google-chrome");
    assert!(
        out.status.success(),
        "google-chrome exited non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn extract_parity_json(dom: &str, tag: &str) -> Value {
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let start = dom.find(marker).unwrap_or_else(|| {
        panic!(
            "Chrome DOM ({tag}) missing ready #parity marker; len={}, head={:?}",
            dom.len(),
            &dom[..dom.len().min(300)]
        )
    }) + marker.len();
    let end = dom[start..]
        .find("</pre>")
        .expect("Chrome DOM missing </pre>")
        + start;
    let raw = dom[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse Chrome JSON ({e}): {raw}"))
}

const WAVE5_PARITY_HTML: &str = r#"<!doctype html><html><head><title>Wave5 Parity</title></head><body>
<pre id="parity"></pre>
<script>
(async () => {
    const allIfaces = [
        'ImageBitmap', 'ProgressEvent', 'CloseEvent', 'SecurityPolicyViolationEvent',
        'UIEvent', 'MouseEvent', 'PointerEvent', 'WheelEvent', 'DragEvent',
        'KeyboardEvent', 'InputEvent', 'FocusEvent', 'CompositionEvent',
        'Touch', 'TouchList', 'TouchEvent',
        'AnimationEvent', 'TransitionEvent', 'ClipboardEvent',
        'HashChangeEvent', 'PopStateEvent', 'PageTransitionEvent',
        'SubmitEvent', 'FormDataEvent', 'ToggleEvent', 'BeforeUnloadEvent',
        'DeviceMotionEvent', 'DeviceMotionEventAcceleration',
        'DeviceMotionEventRotationRate', 'DeviceOrientationEvent',
        'IdleDeadline',
    ];
    const allFns = [
        'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval',
        'queueMicrotask', 'structuredClone', 'atob', 'btoa', 'createImageBitmap',
        'requestAnimationFrame', 'cancelAnimationFrame',
        'webkitRequestAnimationFrame', 'webkitCancelAnimationFrame',
        'requestIdleCallback', 'cancelIdleCallback',
    ];

    const inspectIfaces = (scopeObj) => {
        const out = {};
        for (const n of allIfaces) {
            const C = scopeObj[n];
            if (typeof C !== 'function') { out[n] = null; continue; }
            const p = C.prototype;
            const gDesc = Object.getOwnPropertyDescriptor(scopeObj, n);
            const parentProto = p ? Object.getPrototypeOf(p) : null;
            const parentTag = parentProto === Object.prototype
                ? 'Object'
                : (parentProto && parentProto[Symbol.toStringTag]) || null;
            let ctorKind = 'ok';
            try { new C(); } catch (e) { ctorKind = e.name; }
            out[n] = {
                len: C.length,
                globalDesc: gDesc ? [gDesc.writable, gDesc.enumerable, gDesc.configurable] : null,
                tag: p ? p[Symbol.toStringTag] : null,
                parentTag,
                ctorKind,
            };
        }
        return out;
    };

    const inspectFns = (scopeObj) => {
        const out = {};
        for (const n of allFns) {
            const f = scopeObj[n];
            if (typeof f !== 'function') { out[n] = null; continue; }
            out[n] = {
                len: f.length,
                hasProto: Object.prototype.hasOwnProperty.call(f, 'prototype'),
            };
        }
        return out;
    };

    const workerSrc = `
        const allIfaces = ${JSON.stringify(allIfaces)};
        const allFns = ${JSON.stringify(allFns)};
        const ifaces = {};
        for (const n of allIfaces) {
            const C = self[n];
            if (typeof C !== 'function') { ifaces[n] = null; continue; }
            const p = C.prototype;
            const pp = p ? Object.getPrototypeOf(p) : null;
            ifaces[n] = {
                len: C.length,
                tag: p ? p[Symbol.toStringTag] : null,
                parentTag: pp === Object.prototype ? 'Object' : (pp && pp[Symbol.toStringTag]) || null,
            };
        }
        const fns = {};
        for (const n of allFns) {
            const f = self[n];
            fns[n] = typeof f === 'function'
                ? { len: f.length, hasProto: Object.prototype.hasOwnProperty.call(f, 'prototype') }
                : null;
        }
        postMessage(JSON.stringify({ ifaces, fns, consoleTag: Object.prototype.toString.call(console) }));
    `;
    const workerUrl = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
    const workerReport = await new Promise((resolve) => {
        const w = new Worker(workerUrl);
        w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(workerUrl); resolve(JSON.parse(e.data)); };
        w.onerror = (e) => resolve({ err: String(e && e.message || e) });
    });

    const el = document.getElementById('parity');
    el.textContent = JSON.stringify({
        windowIfaces: inspectIfaces(globalThis),
        windowFns: inspectFns(globalThis),
        windowConsoleTag: Object.prototype.toString.call(console),
        worker: workerReport,
    });
    el.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave5_webidl_parity() {
    let chrome = "/usr/bin/google-chrome";
    assert!(
        std::path::Path::new(chrome).exists(),
        "local Chrome not found at {chrome}"
    );
    let base = spawn_fixture_server(&[("/", "text/html; charset=utf-8", WAVE5_PARITY_HTML)]);
    let url = format!("{base}/");

    let chrome_dom = dump_chrome_dom(chrome, &url, "wave5").await;
    let chrome_json = extract_parity_json(&chrome_dom, "wave5");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    ))
    .await
    .expect("navigate Wave 5 parity page");
    let bo_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read browser_oxide #parity");
    let bo_str: String = serde_json::from_str(&bo_raw).unwrap_or(bo_raw);
    let bo_json: Value = serde_json::from_str(&bo_str).expect("parse browser_oxide JSON");
    drop(page);

    let mut diffs = Vec::new();
    for (name, c_val) in chrome_json["windowIfaces"].as_object().unwrap() {
        let b_val = &bo_json["windowIfaces"][name];
        if b_val != c_val {
            diffs.push(format!("Window.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    for (name, c_val) in chrome_json["windowFns"].as_object().unwrap() {
        let b_val = &bo_json["windowFns"][name];
        if b_val != c_val {
            diffs.push(format!("Window.fn.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    if bo_json["windowConsoleTag"] != chrome_json["windowConsoleTag"] {
        diffs.push(format!(
            "Window.consoleTag: bo={} vs chrome={}",
            bo_json["windowConsoleTag"], chrome_json["windowConsoleTag"]
        ));
    }
    for (name, c_val) in chrome_json["worker"]["ifaces"].as_object().unwrap() {
        let b_val = &bo_json["worker"]["ifaces"][name];
        if b_val != c_val {
            diffs.push(format!("Worker.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    for (name, c_val) in chrome_json["worker"]["fns"].as_object().unwrap() {
        let b_val = &bo_json["worker"]["fns"][name];
        if b_val != c_val {
            diffs.push(format!("Worker.fn.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    if bo_json["worker"]["consoleTag"] != chrome_json["worker"]["consoleTag"] {
        diffs.push(format!(
            "Worker.consoleTag: bo={} vs chrome={}",
            bo_json["worker"]["consoleTag"], chrome_json["worker"]["consoleTag"]
        ));
    }
    assert!(
        diffs.is_empty(),
        "Wave 5 Chrome 148 parity diffs ({}):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}
