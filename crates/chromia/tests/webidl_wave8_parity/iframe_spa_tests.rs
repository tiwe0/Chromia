//! Native iframe child-realm (`iframe_realm`) and native SPA loader
//! (`spa_loader`) functional integration tests for Wave 8 Slice D.

use crate::{eval_async_json, eval_json};
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_windows;
use chromia::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn spawn_local_server(routes: &[(&str, &str, &str)]) -> String {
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

#[tokio::test]
async fn wave8_native_iframe_realm_purity_events_and_postmessage() {
    let res = eval_async_json(
        r#"
        const f = document.createElement('iframe');
        f.setAttribute('name', 'sandbox-frame');
        f.setAttribute('srcdoc', `
            <div id="inner-box">hello</div>
            <script>
                window.__childOwn = 42;
                window.__childEvents = [];
                window.addEventListener('ping', (e) => window.__childEvents.push(e.type));
                window.addEventListener('message', (e) => {
                    e.source.postMessage({ echoed: e.data, realm: window.__childOwn }, '*');
                });
            </script>
        `);
        document.body.appendChild(f);
        const cw = f.contentWindow;
        const cd = f.contentDocument;

        // 1. Cross-realm constructor & prototype distinctness
        const winDistinct = cw.Window !== Window && (cw instanceof cw.Window) && (cw instanceof cw.EventTarget);
        const navDistinct = cw.Navigator !== Navigator
            && cw.Navigator.prototype !== Navigator.prototype
            && (cw.navigator instanceof cw.Navigator)
            && cw.navigator.plugins.length === navigator.plugins.length
            && cw.navigator.webdriver === false;
        const scrDistinct = cw.Screen !== Screen
            && cw.Screen.prototype !== Screen.prototype
            && (cw.screen instanceof cw.Screen)
            && cw.screen.colorDepth === screen.colorDepth;
        const domDistinct = cw.HTMLElement !== HTMLElement
            && cw.HTMLDivElement !== HTMLDivElement
            && cw.SVGSVGElement !== SVGSVGElement
            && cw.Document !== Document
            && cw.HTMLDocument !== HTMLDocument
            && cw.Event !== Event
            && cw.Location !== Location
            && (cd instanceof cw.HTMLDocument)
            && !(cd instanceof HTMLDocument)
            && (cd.getElementById('inner-box') instanceof cw.HTMLDivElement);

        // 2. Native Function.prototype.toString cross-realm
        const navTs = cw.Function.prototype.toString.call(cw.Navigator);
        const fetchTs = cw.Function.prototype.toString.call(window.fetch);

        // 3. Isolated EventTarget (dispatch on parent must not trigger child listener)
        let parentPing = 0;
        window.addEventListener('ping', () => { parentPing++; });
        window.dispatchEvent(new Event('ping'));
        cw.dispatchEvent(new cw.Event('ping'));

        // 4. Bidirectional postMessage round-trip
        const reply = await new Promise((resolve) => {
            window.addEventListener('message', function onMsg(e) {
                if (e.data && e.data.echoed === 'hello-w8') {
                    window.removeEventListener('message', onMsg);
                    resolve({ data: e.data, sourceIsCw: e.source === cw });
                }
            });
            cw.postMessage('hello-w8', '*');
        });

        // 5. Late srcdoc update via anchor.get_creation_context()
        f.srcdoc = '<p id="late-p">updated</p><script>window.__lateRan = true;</script>';
        const lateOk = cd.getElementById('late-p')?.textContent === 'updated' && cw.__lateRan === true;

        // 6. Cross-origin transition invalidates realm to SecurityError proxy
        const xo = document.createElement('iframe');
        document.body.appendChild(xo);
        const beforeXo = xo.contentDocument !== null;
        xo.setAttribute('src', 'https://other.invalid/page');
        let xoThrew = false;
        try { void xo.contentWindow.document; } catch (e) { xoThrew = e.name === 'SecurityError'; }
        const afterXoDocNull = xo.contentDocument === null;

        return {
            winDistinct,
            navDistinct,
            scrDistinct,
            domDistinct,
            navTsOk: navTs === 'function Navigator() { [native code] }',
            fetchTsOk: fetchTs.includes('[native code]'),
            frameNameOk: cw.name === 'sandbox-frame' && cw.frameElement === f && window[0] === cw,
            isolatedEventsOk: parentPing === 1 && cw.__childEvents.length === 1,
            replyOk: reply.sourceIsCw && reply.data.echoed === 'hello-w8' && reply.data.realm === 42,
            lateOk,
            xoTransitionOk: beforeXo && xoThrew && afterXoDocNull,
        };
        "#,
    )
    .await;

    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "iframe realm check '{k}' failed: {res:#}");
    }
}

#[tokio::test]
async fn wave8_native_spa_loader_scripts_modules_stylesheets_and_workers() {
    let base = spawn_local_server(&[
        (
            "/index.html",
            "text/html; charset=utf-8",
            "<!doctype html><html><head></head><body><div id='styled'>hi</div><div id='out'></div></body></html>",
        ),
        (
            "/sync.js",
            "application/javascript",
            "window.__syncRan = (window.__syncRan || 0) + 1; window.__syncCurTag = document.currentScript && document.currentScript.tagName;",
        ),
        (
            "/mod.mjs",
            "application/javascript",
            "window.__modLoaded = 'esm-ok';",
        ),
        (
            "/dyn.css",
            "text/css",
            "#styled { color: rgb(7, 8, 9); }",
        ),
        (
            "/frame.html?k=v",
            "text/html; charset=utf-8",
            "<!doctype html><body><span id='f-el'>from-src</span><script>window.__srcLocSearch = location.search;</script></body>",
        ),
    ]);

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("http client");
    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/index.html"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        None::<&SpaWaitOptions>,
    ))
    .await
    .expect("navigate index");

    let script = r#"(async () => {
        // 1. Inline classic script + document.currentScript
        let inlineCur = null;
        const sInline = document.createElement('script');
        sInline.textContent = 'window.__inlineCur = document.currentScript && document.currentScript.tagName;';
        document.body.appendChild(sInline);
        inlineCur = window.__inlineCur;
        const curClearedAfter = document.currentScript === null;

        // 2. Sync external classic script + single load event
        let syncLoads = 0;
        const sSync = document.createElement('script');
        sSync.src = '/sync.js';
        sSync.addEventListener('load', () => { syncLoads++; });
        document.body.appendChild(sSync);

        // 3. Dynamic ES module script
        let modLoads = 0;
        const modDone = new Promise((resolve) => {
            const sMod = document.createElement('script');
            sMod.type = 'module';
            sMod.src = '/mod.mjs';
            sMod.addEventListener('load', () => { modLoads++; resolve(true); });
            sMod.addEventListener('error', () => resolve(false));
            document.body.appendChild(sMod);
        });
        const modOk = await modDone;

        // 4. Dynamic <link rel="stylesheet"> + CSSOM injection + load event
        let cssLoads = 0;
        const cssDone = new Promise((resolve) => {
            const link = document.createElement('link');
            link.rel = 'stylesheet';
            link.href = '/dyn.css';
            link.addEventListener('load', () => { cssLoads++; resolve(true); });
            link.addEventListener('error', () => resolve(false));
            document.head.appendChild(link);
        });
        const cssOk = await cssDone;
        const styledColor = getComputedStyle(document.getElementById('styled')).color;

        // 5. Same-origin iframe src fetch + location.search + script execution
        const fr = document.createElement('iframe');
        fr.src = '/frame.html?k=v';
        document.body.appendChild(fr);
        const sameOriginFrameOk = fr.contentWindow.location.search === '?k=v'
            && fr.contentWindow.__srcLocSearch === '?k=v'
            && fr.contentDocument.getElementById('f-el')?.textContent === 'from-src';

        // 6. Native Worker & SharedWorker helpers
        const wUrl = URL.createObjectURL(new Blob([
            'onmessage = (e) => postMessage({ got: e.data.x * 2, mapVal: e.data.m.get("a") });'
        ], { type: 'text/javascript' }));
        const workerRes = await new Promise((resolve, reject) => {
            const w = new Worker(wUrl);
            w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(wUrl); resolve(e.data); };
            w.onerror = (e) => reject(e);
            w.postMessage({ x: 21, m: new Map([['a', 99]]) });
        });

        globalThis.__spaOut = JSON.stringify({
            inlineOk: inlineCur === 'SCRIPT' && curClearedAfter,
            syncOk: window.__syncRan === 1 && window.__syncCurTag === 'SCRIPT' && syncLoads === 1,
            modOk: modOk && modLoads === 1 && window.__modLoaded === 'esm-ok',
            cssOk: cssOk && cssLoads === 1 && styledColor === 'rgb(7, 8, 9)',
            sameOriginFrameOk,
            workerOk: workerRes.got === 42 && workerRes.mapVal === 99,
        });
    })()"#;
    page.evaluate(script).expect("run spa loader script");
    for _ in 0..60 {
        page.evaluate_async("void 0", Duration::from_millis(50))
            .await
            .ok();
        if page
            .evaluate("typeof globalThis.__spaOut === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    let raw = page
        .evaluate("globalThis.__spaOut || 'null'")
        .expect("read __spaOut");
    let res: Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad JSON ({e}): {raw}"));
    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "spa_loader check '{k}' failed: {res:#}");
    }
}

#[tokio::test]
async fn wave8_document_write_recursion_guard_never_overflows() {
    let res = eval_json(
        r#"
        window.__dwCount = 0;
        document.write('<script>window.__dwCount++; if (window.__dwCount < 200) document.write("<script>window.__dwCount++; document.write(\\"<script>window.__dwCount++;<\\/script>\\");<\\/script>");</script>');
        return { count: window.__dwCount, bounded: window.__dwCount > 0 && window.__dwCount <= 128 };
        "#,
    )
    .await;
    assert_eq!(res["bounded"], true, "document.write guard failed: {res:#}");
}

#[tokio::test]
async fn wave8_iframe_xo_traps_detach_compaction_and_postmessage_safety() {
    let res = eval_async_json(
        r#"
        // 1. Stealth: zero `__ifAppendCount` leak on window
        const noLeakBefore = !('__ifAppendCount' in window)
            && !Object.getOwnPropertyNames(window).includes('__ifAppendCount');

        // 2. Detached iframe access does NOT pollute window[0..N] / window.length
        const detached = document.createElement('iframe');
        void detached.contentWindow;
        const detachedClean = window.length === 0 && !(0 in window);

        // 3. Connected iframe registration + removal compaction + nested removal
        const f1 = document.createElement('iframe');
        const f2 = document.createElement('iframe');
        document.body.appendChild(f1);
        document.body.appendChild(f2);
        const cw1 = f1.contentWindow;
        const cw2 = f2.contentWindow;
        const bothRegistered = window.length === 2 && window[0] === cw1 && window[1] === cw2;
        const noLeakAfterAppend = !('__ifAppendCount' in window);

        f1.remove();
        const afterRemoveFirst = window.length === 1 && window[0] === cw2 && !(1 in window);

        // Nested iframe inside f2
        const inner = f2.contentDocument.createElement('iframe');
        f2.contentDocument.body.appendChild(inner);
        const nestedAdded = cw2.length === 1 && cw2[0] === inner.contentWindow;
        inner.remove();
        const nestedRemoved = cw2.length === 0 && !(0 in cw2);

        f2.remove();
        const afterRemoveAll = window.length === 0 && !(0 in window);

        // 4. Cross-origin SecurityError Proxy traps (HTML §7.2.3.4) + XO -> same-origin transition
        const xo = document.createElement('iframe');
        xo.setAttribute('src', 'https://other.invalid/page');
        document.body.appendChild(xo);
        const xoCw = xo.contentWindow;
        const throwsSec = (fn) => {
            try { fn(); return false; } catch (e) { return e && e.name === 'SecurityError'; }
        };
        const xoTrapsOk = Object.getPrototypeOf(xoCw) === null
            && Object.isExtensible(xoCw) === true
            && Object.keys(xoCw).length === 0
            && Reflect.ownKeys(xoCw).length === 0
            && Object.getOwnPropertyDescriptor(xoCw, Symbol.toStringTag) === undefined
            && throwsSec(() => Object.getOwnPropertyDescriptor(xoCw, 'x'))
            && throwsSec(() => Object.defineProperty(xoCw, 'x', { value: 1 }))
            && throwsSec(() => { 'use strict'; delete xoCw.x; })
            && throwsSec(() => Object.preventExtensions(xoCw))
            && throwsSec(() => Object.setPrototypeOf(xoCw, null));

        // Transition cross-origin -> same-origin via srcdoc
        xo.srcdoc = '<div id="recovered">same-origin-again</div>';
        const xoRecoveredOk = xo.contentDocument !== null
            && xo.contentDocument.getElementById('recovered')?.textContent === 'same-origin-again'
            && xo.contentWindow !== xoCw;
        xo.remove();

        // 5. postMessage DataCloneError & throwing targetOrigin propagation
        const pmFrame = document.createElement('iframe');
        pmFrame.srcdoc = `<script>
            window.__got = [];
            window.addEventListener('message', (e) => window.__got.push({ data: e.data, origin: e.origin }));
        </script>`;
        document.body.appendChild(pmFrame);
        const pmCw = pmFrame.contentWindow;

        let dataCloneOk = false;
        try { pmCw.postMessage(() => {}, '*'); } catch (e) { dataCloneOk = e && e.name === 'DataCloneError'; }

        let symOriginOk = false;
        try { pmCw.postMessage('hi', Symbol()); } catch (e) {
            symOriginOk = e instanceof pmCw.TypeError && e.name === 'TypeError';
        }

        let throwOriginOk = false;
        try {
            pmCw.postMessage('hi', { toString() { throw new RangeError('bad-origin'); } });
        } catch (e) {
            throwOriginOk = e instanceof RangeError && e.message === 'bad-origin';
        }

        // Mismatched targetOrigin must drop delivery; '*' must deliver with sender's origin
        pmCw.postMessage('spoofed', 'https://spoofed.invalid');
        pmCw.postMessage('allowed', '*');
        await Promise.resolve();
        await Promise.resolve();
        const pmOriginFilterOk = pmCw.__got.length === 1
            && pmCw.__got[0].data === 'allowed'
            && pmCw.__got[0].origin === location.origin;
        pmFrame.remove();

        // 6. SharedWorker options exception propagation
        let swNameThrowOk = false;
        try {
            new SharedWorker('data:text/javascript,', {
                get name() { throw new RangeError('name-boom'); },
            });
        } catch (e) {
            swNameThrowOk = e instanceof RangeError && e.message === 'name-boom';
        }
        let swTypeSymOk = false;
        try {
            new SharedWorker('data:text/javascript,', { type: Symbol() });
        } catch (e) {
            swTypeSymOk = e instanceof TypeError;
        }

        return {
            noLeakBefore,
            detachedClean,
            bothRegistered,
            noLeakAfterAppend,
            afterRemoveFirst,
            nestedAdded,
            nestedRemoved,
            afterRemoveAll,
            xoTrapsOk,
            xoRecoveredOk,
            dataCloneOk,
            symOriginOk,
            throwOriginOk,
            pmOriginFilterOk,
            swNameThrowOk,
            swTypeSymOk,
        };
        "#,
    )
    .await;

    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "round1 regression check '{k}' failed: {res:#}");
    }
}

#[tokio::test]
async fn wave8_spa_loader_generation_guard_drops_stale_in_flight_script() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow server");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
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
                let (ct, body) = match path {
                    "/index.html" => (
                        "text/html; charset=utf-8",
                        "<!doctype html><html><body><div id='a'></div></body></html>",
                    ),
                    "/slow.css" => {
                        std::thread::sleep(Duration::from_millis(120));
                        ("text/css", "#a { color: rgb(1, 2, 3); }")
                    }
                    _ => ("text/plain", "not found"),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    let base = format!("http://{addr}");

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("http client");
    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/index.html"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        None::<&SpaWaitOptions>,
    ))
    .await
    .expect("navigate slow server");

    // 1. Verify HTTP-origin postMessage sets event.origin = sender origin & filters targetOrigin
    let pm_ok = page
        .evaluate(
            r#"
            const pmf = document.createElement('iframe');
            pmf.srcdoc = `<script>
                window.__msgs = [];
                window.addEventListener('message', (e) => window.__msgs.push({ data: e.data, origin: e.origin }));
            </script>`;
            document.body.appendChild(pmf);
            window.__pmCw = pmf.contentWindow;
            window.__pmCw.postMessage('star', '*');
            window.__pmCw.postMessage('exact', location.origin);
            window.__pmCw.postMessage('wrong', 'https://other.invalid');
            'ok'
            "#,
        )
        .expect("enqueue http postMessage");
    assert_eq!(pm_ok, "ok");
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(30))
        .await;
    let pm_json = page
        .evaluate("JSON.stringify({ msgs: window.__pmCw.__msgs, origin: location.origin })")
        .expect("read http postMessage");
    let pm_v: Value = serde_json::from_str(&pm_json).expect("pm json");
    let expected_origin = pm_v["origin"].as_str().unwrap();
    let msgs = pm_v["msgs"].as_array().unwrap();
    assert_eq!(
        msgs.len(),
        2,
        "wrong targetOrigin must be dropped: {pm_v:#}"
    );
    assert_eq!(msgs[0]["data"], "star");
    assert_eq!(msgs[0]["origin"], expected_origin);
    assert_eq!(msgs[1]["data"], "exact");
    assert_eq!(msgs[1]["origin"], expected_origin);

    // 2. Start a slow async <link rel="stylesheet"> fetch, then immediately invoke
    // `__resetDomRegistries()` (bumping SpaLoaderState.generation) to simulate warm reuse!
    page.evaluate(
        r#"
        window.__staleLoaded = false;
        const l = document.createElement('link');
        l.rel = 'stylesheet';
        l.href = '/slow.css';
        l.addEventListener('load', () => { window.__staleLoaded = true; });
        document.head.appendChild(l);
        __resetDomRegistries();
        "#,
    )
    .expect("start slow css + reset");

    // Wait longer than the 120ms server delay so the stale promise settles.
    for _ in 0..8 {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(40))
            .await;
    }

    let check = page
        .evaluate(
            "JSON.stringify({ staleLoaded: window.__staleLoaded, color: getComputedStyle(document.getElementById('a')).color, pending: _chromia.__pendingScripts, noIfLeak: !('__ifAppendCount' in window) })",
        )
        .expect("check stale guard");
    let v: Value = serde_json::from_str(&check).expect("json");
    assert_eq!(
        v["staleLoaded"], false,
        "stale link load event must not fire after reset: {v:#}"
    );
    assert_ne!(
        v["color"], "rgb(1, 2, 3)",
        "stale stylesheet must not be injected after reset: {v:#}"
    );
    assert_eq!(
        v["pending"], 0,
        "pendingScripts must remain 0 after reset: {v:#}"
    );
    assert_eq!(
        v["noIfLeak"], true,
        "__ifAppendCount must not exist after reset: {v:#}"
    );
}
