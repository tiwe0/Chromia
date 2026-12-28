//! Local Google Chrome differential parity test (`#[ignore]`) covering all
//! 28 Wave 2 native WebIDL interfaces + legacy aliases (`WebKitCSSMatrix`,
//! `WebKitMutationObserver`).

use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn spawn_fixture_server(routes: &[(&'static str, &'static str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local port");
    let addr = listener.local_addr().unwrap();
    let table: Vec<(String, String)> = routes
        .iter()
        .map(|(p, b)| ((*p).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let clean = path.split('?').next().unwrap_or(path);
            let (status, ct, body) = match table.iter().find(|(p, _)| p == clean) {
                Some((_, b)) => ("200 OK", "text/html; charset=utf-8", b.as_str()),
                None => ("404 Not Found", "text/plain", "not found"),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}

const WAVE2_CHROME_PARITY_HTML: &str = r#"<!doctype html><html><body><div id="target" style="width:120px;height:40px">hi</div><pre id="parity"></pre><script>
(async () => {
    const names = [
        'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
        'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
        'MessageChannel', 'MessagePort',
        'History', 'Location', 'Storage', 'StorageEvent',
        'MutationObserver', 'MutationRecord',
        'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize',
        'IntersectionObserver', 'IntersectionObserverEntry',
        'Performance', 'PerformanceEntry', 'PerformanceMark', 'PerformanceMeasure',
        'PerformanceResourceTiming', 'PerformanceNavigationTiming',
        'PerformanceObserver', 'PerformanceObserverEntryList',
    ];
    const surface = {};
    for (const n of names) {
        const C = globalThis[n];
        const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
        const p = C.prototype;
        const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
        const mKey = Object.getOwnPropertyNames(p).find(
            k => k !== 'constructor' && typeof Object.getOwnPropertyDescriptor(p, k)?.value === 'function'
        );
        const gKey = Object.getOwnPropertyNames(p).find(
            k => typeof Object.getOwnPropertyDescriptor(p, k)?.get === 'function'
        );
        let illegalThrows = true;
        if (gKey) {
            try { Object.getOwnPropertyDescriptor(p, gKey).get.call({}); illegalThrows = false; }
            catch (e) { illegalThrows = e instanceof TypeError; }
        } else if (mKey) {
            try { Object.getOwnPropertyDescriptor(p, mKey).value.call({}); illegalThrows = false; }
            catch (e) { illegalThrows = e instanceof TypeError; }
        }
        let extNoLeak = true;
        const probeFn = mKey ? Object.getOwnPropertyDescriptor(p, mKey).value
            : (gKey ? Object.getOwnPropertyDescriptor(p, gKey).get : null);
        if (probeFn) {
            try { globalThis.__e = probeFn; eval('class __K extends globalThis.__e {}'); extNoLeak = false; }
            catch (e) { extNoLeak = String(e.message).includes('[native code]'); }
            finally { delete globalThis.__e; }
        }
        surface[n] = {
            ctorNative: Function.prototype.toString.call(C) === `function ${n}() { [native code] }`,
            globalEnum: gDesc.enumerable,
            ctorParent: Object.getPrototypeOf(C)?.name || '',
            protoParent: Object.getPrototypeOf(p)?.constructor?.name || null,
            tag: tagDesc ? [tagDesc.value, tagDesc.writable, tagDesc.enumerable, tagDesc.configurable] : null,
            illegalThrows,
            extNoLeak,
        };
    }

    // 1. Geometry
    const r = new DOMRect(10, 20, 30, 40);
    const rNeg = DOMRectReadOnly.fromRect({ x: 10, y: 20, width: -5, height: -8 });
    const pt = new DOMPoint(2, 3, 0, 1);
    const mat = new DOMMatrix().translate(10, 20).scale(2, 3);
    const ptT = pt.matrixTransform(mat);
    const q = DOMQuad.fromRect({ x: 1, y: 2, width: 3, height: 4 });

    // 2. Channel Messaging
    const ch = new MessageChannel();
    const msgVal = await new Promise((resolve) => {
        ch.port1.onmessage = (e) => resolve([e instanceof MessageEvent, e.data.n]);
        ch.port2.postMessage({ n: 42 });
    });
    ch.port1.close();
    ch.port2.close();

    // 3. Navigation & Storage
    localStorage.clear();
    localStorage.setItem('k1', 'v1');
    const lsCheck = [
        localStorage instanceof Storage,
        localStorage.getItem('k1'),
        localStorage.k1,
        'k1' in localStorage,
        localStorage.length,
        localStorage.key(0),
    ];
    localStorage.removeItem('k1');
    const se = new StorageEvent('storage', { key: 'a', oldValue: '1', newValue: '2', url: 'https://x.test/' });
    const prevSr = history.scrollRestoration;
    history.scrollRestoration = 'manual';
    const nextSr = history.scrollRestoration;
    history.scrollRestoration = prevSr;
    history.pushState({ step: 1 }, '', '#s1');
    const histCheck = [history instanceof History, history.state.step, prevSr, nextSr];

    // 4. Observers
    const el = document.getElementById('target');
    const moRes = await new Promise((resolve) => {
        const mo = new MutationObserver((recs) => {
            mo.disconnect();
            resolve([
                recs[0] instanceof MutationRecord,
                recs[0].type,
                recs[0].attributeName,
                recs[0].oldValue,
            ]);
        });
        mo.observe(el, { attributes: true, attributeOldValue: true });
        el.setAttribute('data-x', '1');
    });

    // 5. Performance
    const mk = performance.mark('w2_a', { startTime: 5.0, detail: { ok: 1 } });
    const ms = performance.measure('w2_span', { start: 'w2_a', duration: 3.5, detail: { z: 9 } });
    const poRes = await new Promise((resolve) => {
        const po = new PerformanceObserver((list) => {
            po.disconnect();
            resolve([
                list instanceof PerformanceObserverEntryList,
                list.getEntriesByType('mark').map(e => e.name),
            ]);
        });
        po.observe({ type: 'mark', buffered: true });
    });

    const report = {
        surface,
        aliases: [
            globalThis.WebKitCSSMatrix === globalThis.DOMMatrix,
            globalThis.WebKitMutationObserver === globalThis.MutationObserver,
        ],
        behavior: {
            geometry: [
                r.top, r.right, r.bottom, r.left,
                rNeg.top, rNeg.right, rNeg.bottom, rNeg.left,
                ptT.x, ptT.y, mat.is2D, mat.isIdentity,
                q.getBounds().width, q.getBounds().height,
            ],
            messaging: [ch.port1 instanceof MessagePort, ch.port1 instanceof EventTarget, msgVal],
            storageNav: [
                lsCheck,
                se instanceof Event, se.key, se.oldValue, se.newValue,
                histCheck,
                location instanceof Location,
            ],
            observers: [moRes],
            performance: [
                performance instanceof Performance,
                performance instanceof EventTarget,
                Object.getOwnPropertyNames(performance).length,
                mk instanceof PerformanceMark,
                mk instanceof PerformanceEntry,
                mk.detail.ok,
                ms instanceof PerformanceMeasure,
                ms.startTime,
                ms.duration,
                ms.detail.z,
                poRes[0],
                poRes[1].includes('w2_a'),
                typeof Object.getOwnPropertyDescriptor(PerformanceObserver, 'supportedEntryTypes').get === 'function',
            ],
        },
    };
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify(report);
    out.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave2_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave2_webidl_parity: {chrome} not found");
        return;
    }

    let base = spawn_fixture_server(&[("/", WAVE2_CHROME_PARITY_HTML)]);
    let url = format!("{base}/");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    )
    .await
    .expect("BrowserOxide navigate");
    let oxide_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read BrowserOxide report");
    let oxide_json: Value = serde_json::from_str(&oxide_raw).expect("parse BrowserOxide JSON");

    // 2. Run in local Chrome 148 with clean isolated profile and no D-Bus hang
    let profile_dir =
        std::env::temp_dir().join(format!("bo_webidl_w2_parity_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
    let args = [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--no-proxy-server",
        "--mute-audio",
        "--no-first-run",
        &user_data_arg,
        "--virtual-time-budget=5000",
        "--dump-dom",
        &url,
    ];
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(&chrome)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .expect("local google-chrome timed out")
        .expect("spawn local google-chrome");
    assert!(
        out.status.success(),
        "google-chrome exited non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dom = String::from_utf8_lossy(&out.stdout);
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let start = dom
        .find(marker)
        .unwrap_or_else(|| panic!("Chrome DOM missing ready #parity marker; len={}", dom.len()))
        + marker.len();
    let end = dom[start..]
        .find("</pre>")
        .expect("Chrome DOM missing </pre>")
        + start;
    let chrome_raw = dom[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let chrome_json: Value = serde_json::from_str(&chrome_raw)
        .unwrap_or_else(|e| panic!("parse Chrome JSON ({e}): {chrome_raw}"));

    assert_eq!(
        oxide_json["surface"], chrome_json["surface"],
        "Wave 2 surface mismatch vs local Chrome!"
    );
    assert_eq!(
        oxide_json["aliases"], chrome_json["aliases"],
        "Wave 2 alias mismatch vs local Chrome!"
    );
    assert_eq!(
        oxide_json["behavior"], chrome_json["behavior"],
        "Wave 2 behavior mismatch vs local Chrome!"
    );
}
