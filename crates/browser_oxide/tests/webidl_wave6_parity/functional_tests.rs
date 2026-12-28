//! Deep functional Wave 6 tests:
//! - `Cache` / `CacheStorage` / `StorageManager` (buffered + streaming put, Vary/search matching, quota/errors, estimate, warm-reuse clear)
//! - `CookieStore` / `CookieChangeEvent` (`document.cookie` sync, events, validation)
//! - `fetch` / `XMLHttpRequest` / `BroadcastChannel` / `indexedDB` end-to-end smoke
//! - V8 startup snapshot restore & 100-graph cyclic GC reclamation

use super::{eval_async_json, eval_async_json_at_url, new_clean_runtime};
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::snapshot::get_snapshot;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::Page;
use deno_core::v8;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

#[tokio::test]
async fn wave6_cache_storage_and_storage_manager_end_to_end() {
    let res = eval_async_json(
        r#"
        const c1 = await caches.open('v1');
        const c2 = await caches.open('v2');
        const hasV1 = await caches.has('v1');
        const hasMissing = await caches.has('nope');
        const namesBefore = await caches.keys();

        // Put buffered + streaming Response, check bodyUsed flips true
        const r1 = new Response('hello-cache', { status: 200, headers: { 'X-Tag': 'a', 'Vary': 'Accept-Language' } });
        await c1.put(new Request('https://example.com/item?q=1', { headers: { 'Accept-Language': 'en' } }), r1);
        const bodyUsedAfterPut = r1.bodyUsed;

        const streamBody = new ReadableStream({
            start(ctrl) { ctrl.enqueue(new TextEncoder().encode('streamed-ok')); ctrl.close(); }
        });
        await c1.put('https://example.com/stream', new Response(streamBody));
        await c2.put('https://example.com/other', new Response('from-v2'));

        // Exact match + ignoreSearch + Vary check + CacheStorage.match
        const hit1 = await c1.match(new Request('https://example.com/item?q=1', { headers: { 'Accept-Language': 'en' } }));
        const hit1Text = hit1 ? await hit1.text() : null;
        const varyMiss = await c1.match(new Request('https://example.com/item?q=1', { headers: { 'Accept-Language': 'fr' } }));
        const varyIgnored = await c1.match(
            new Request('https://example.com/item?q=2', { headers: { 'Accept-Language': 'fr' } }),
            { ignoreSearch: true, ignoreVary: true }
        );
        const streamHit = await c1.match('https://example.com/stream');
        const streamText = streamHit ? await streamHit.text() : null;
        const globalHit = await caches.match('https://example.com/other');
        const globalHitText = globalHit ? await globalHit.text() : null;
        const scopedMiss = await caches.match('https://example.com/other', { cacheName: 'v1' });

        const allC1 = await c1.matchAll();
        const keysC1 = await c1.keys();

        // Rejection checks: POST, non-http(s), status 206, Vary: *, already-used Response
        const rejectsTypeErr = async (fn) => {
            try { await fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const rejPost = await rejectsTypeErr(() => c1.put(new Request('https://example.com/p', { method: 'POST' }), new Response('x')));
        const rejScheme = await rejectsTypeErr(() => c1.put('ftp://example.com/f', new Response('x')));
        const rej206 = await rejectsTypeErr(() => c1.put('https://example.com/r', new Response('x', { status: 206 })));
        const rejVaryStar = await rejectsTypeErr(() => c1.put('https://example.com/v', new Response('x', { headers: { 'Vary': '*' } })));
        const rejUsed = await rejectsTypeErr(() => c1.put('https://example.com/u', r1));

        // StorageManager.estimate reflects live cache usage
        const estBefore = await navigator.storage.estimate();
        const persisted = await navigator.storage.persisted();
        const persist = await navigator.storage.persist();
        let dirErrName = '';
        try { await navigator.storage.getDirectory(); } catch (e) { dirErrName = e.name; }

        const delEntry = await c1.delete('https://example.com/stream');
        const delEntryAgain = await c1.delete('https://example.com/stream');
        const delV2 = await caches.delete('v2');
        const namesAfter = await caches.keys();

        return {
            hasV1, hasMissing, namesBefore, namesAfter,
            bodyUsedAfterPut, hit1Text,
            varyMissUndef: varyMiss === undefined,
            varyIgnoredOk: varyIgnored instanceof Response,
            streamText, globalHitText,
            scopedMissUndef: scopedMiss === undefined,
            allC1Len: allC1.length,
            keysC1Ok: keysC1.length === 2 && keysC1.every(k => k instanceof Request),
            rejectionsOk: rejPost && rejScheme && rej206 && rejVaryStar && rejUsed,
            estOk: estBefore.quota === 128849018880 && estBefore.usageDetails.caches > 0 && estBefore.usage >= estBefore.usageDetails.caches,
            persistOk: persisted === false && persist === false && dirErrName === 'SecurityError',
            deleteOk: delEntry === true && delEntryAgain === false && delV2 === true,
        };
        "#,
    )
    .await;
    assert_eq!(res["hasV1"], true, "res: {res:#}");
    assert_eq!(res["hasMissing"], false, "res: {res:#}");
    assert_eq!(res["namesBefore"], serde_json::json!(["v1", "v2"]));
    assert_eq!(res["namesAfter"], serde_json::json!(["v1"]));
    assert_eq!(res["bodyUsedAfterPut"], true, "res: {res:#}");
    assert_eq!(res["hit1Text"], "hello-cache", "res: {res:#}");
    assert_eq!(res["varyMissUndef"], true, "res: {res:#}");
    assert_eq!(res["varyIgnoredOk"], true, "res: {res:#}");
    assert_eq!(res["streamText"], "streamed-ok", "res: {res:#}");
    assert_eq!(res["globalHitText"], "from-v2", "res: {res:#}");
    assert_eq!(res["scopedMissUndef"], true, "res: {res:#}");
    assert_eq!(res["allC1Len"], 2, "res: {res:#}");
    assert_eq!(res["keysC1Ok"], true, "res: {res:#}");
    assert_eq!(res["rejectionsOk"], true, "res: {res:#}");
    assert_eq!(res["estOk"], true, "res: {res:#}");
    assert_eq!(res["persistOk"], true, "res: {res:#}");
    assert_eq!(res["deleteOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave6_cookie_store_and_change_event_end_to_end() {
    let res = eval_async_json(
        r#"
        const events = [];
        cookieStore.onchange = (e) => {
            events.push({
                via: 'prop',
                isCce: e instanceof CookieChangeEvent,
                chFrozen: Object.isFrozen(e.changed),
                delFrozen: Object.isFrozen(e.deleted),
                changed: e.changed.map(c => c.name + '=' + c.value),
                deleted: e.deleted.map(c => c.name),
            });
        };
        let listenerCount = 0;
        cookieStore.addEventListener('change', () => { listenerCount++; });

        await cookieStore.set('alpha', '1');
        await cookieStore.set({ name: 'beta', value: '2', path: '/', sameSite: 'lax' });
        const gotAlpha = await cookieStore.get('alpha');
        const all = await cookieStore.getAll();
        const docCookieHasBoth = document.cookie.includes('alpha=1') && document.cookie.includes('beta=2');

        // document.cookie write visible via cookieStore.get
        document.cookie = 'gamma=3; path=/';
        const gotGamma = await cookieStore.get({ name: 'gamma' });

        await cookieStore.delete('alpha');
        const afterDelete = await cookieStore.get('alpha');

        // Validation rejections
        const rejTypeErr = async (fn) => {
            try { await fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const rejHost = await rejTypeErr(() => cookieStore.set({ name: '__Host-x', value: '1', path: '/sub' }));
        const rejPath = await rejTypeErr(() => cookieStore.set({ name: 'x', value: '1', path: 'relative' }));
        const rejSameSite = await rejTypeErr(() => cookieStore.set({ name: 'x', value: '1', sameSite: 'invalid' }));

        const manual = new CookieChangeEvent('change', {
            changed: [{ name: 'm', value: '9' }],
            deleted: [{ name: 'd', value: '0' }],
        });

        return {
            gotAlphaOk: gotAlpha && gotAlpha.name === 'alpha' && gotAlpha.value === '1',
            allLen: all.length,
            docCookieHasBoth,
            gotGammaVal: gotGamma ? gotGamma.value : null,
            afterDeleteNull: afterDelete === null,
            eventsCount: events.length,
            listenerCount,
            eventsOk: events.length === 3
                && events.every(e => e.isCce && e.chFrozen && e.delFrozen)
                && events[0].changed[0] === 'alpha=1'
                && events[2].deleted[0] === 'alpha',
            validationsOk: rejHost && rejPath && rejSameSite,
            manualOk: manual instanceof CookieChangeEvent && manual instanceof Event
                && Object.isFrozen(manual.changed) && manual.changed[0].name === 'm'
                && manual.deleted[0].name === 'd',
        };
        "#,
    )
    .await;
    assert_eq!(res["gotAlphaOk"], true, "res: {res:#}");
    assert_eq!(res["allLen"], 2, "res: {res:#}");
    assert_eq!(res["docCookieHasBoth"], true, "res: {res:#}");
    assert_eq!(res["gotGammaVal"], "3", "res: {res:#}");
    assert_eq!(res["afterDeleteNull"], true, "res: {res:#}");
    assert_eq!(res["eventsCount"], 3, "res: {res:#}");
    assert_eq!(res["listenerCount"], 3, "res: {res:#}");
    assert_eq!(res["eventsOk"], true, "res: {res:#}");
    assert_eq!(res["validationsOk"], true, "res: {res:#}");
    assert_eq!(res["manualOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave6_fetch_xhr_broadcast_channel_and_indexeddb_smoke() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http fixture");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let body = r#"{"ok":true,"from":"wave6"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    let base_url = format!("http://{addr}/");
    let res = eval_async_json_at_url(
        &base_url,
        &format!(
            r#"
            // 1. Native fetch + Cache.add
            const fResp = await fetch('{base_url}api');
            const fJson = await fResp.json();
            const cache = await caches.open('net-v1');
            await cache.add('{base_url}api');
            const cachedResp = await cache.match('{base_url}api');
            const cachedJson = cachedResp ? await cachedResp.json() : null;

            // 2. Native XMLHttpRequest async
            const xhrText = await new Promise((resolve, reject) => {{
                const x = new XMLHttpRequest();
                x.open('GET', '{base_url}api');
                x.onload = () => resolve(x.responseText);
                x.onerror = () => reject(new Error('xhr error'));
                x.send();
            }});

            // 3. Native BroadcastChannel delivery
            const bc1 = new BroadcastChannel('w6-chan');
            const bc2 = new BroadcastChannel('w6-chan');
            const bcGot = await new Promise((resolve) => {{
                bc2.onmessage = (e) => resolve(e.data);
                bc1.postMessage({{ hello: 'bc', nums: [1, 2] }});
            }});
            bc1.close();
            bc2.close();

            // 4. Native IndexedDB + StorageManager.estimate() IDB bytes
            const idbVal = await new Promise((resolve, reject) => {{
                const req = indexedDB.open('w6-db', 1);
                req.onupgradeneeded = () => {{
                    req.result.createObjectStore('kv', {{ keyPath: 'id' }});
                }};
                req.onsuccess = () => {{
                    const db = req.result;
                    const tx = db.transaction('kv', 'readwrite');
                    tx.objectStore('kv').put({{ id: 1, payload: 'stored-in-native-idb' }});
                    tx.oncomplete = () => {{
                        const r2 = db.transaction('kv', 'readonly').objectStore('kv').get(1);
                        r2.onsuccess = () => {{ db.close(); resolve(r2.result && r2.result.payload); }};
                    }};
                }};
                req.onerror = () => reject(req.error);
            }});
            const est = await navigator.storage.estimate();

            return {{
                fetchOk: fJson.ok === true && fJson.from === 'wave6',
                cacheAddOk: cachedJson && cachedJson.from === 'wave6',
                xhrOk: JSON.parse(xhrText).from === 'wave6',
                bcOk: bcGot && bcGot.hello === 'bc' && bcGot.nums[1] === 2,
                idbOk: idbVal === 'stored-in-native-idb',
                idbBytesPositive: est.usageDetails.indexedDB > 0,
            }};
            "#
        ),
    )
    .await;
    assert_eq!(res["fetchOk"], true, "res: {res:#}");
    assert_eq!(res["cacheAddOk"], true, "res: {res:#}");
    assert_eq!(res["xhrOk"], true, "res: {res:#}");
    assert_eq!(res["bcOk"], true, "res: {res:#}");
    assert_eq!(res["idbOk"], true, "res: {res:#}");
    assert_eq!(res["idbBytesPositive"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave6_snapshot_restore_warm_reuse_and_100_graph_cyclic_gc() {
    // 1. Warm reuse clears CacheStorage and cookieStore.onchange cleanly
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/p1",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    page.evaluate(
        "caches.open('stale').then(c => c.put('https://example.com/s', new Response('old'))); cookieStore.onchange = () => {};",
    )
    .expect("seed cache and onchange");
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(50))
        .await;
    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body></body></html>",
        "https://example.com/p2",
    );
    page.evaluate("caches.keys().then(ks => { window.__postReuse = JSON.stringify({ ks, onchangeNull: cookieStore.onchange === null }); });")
        .expect("check post-reuse");
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(50))
        .await;
    let post_raw = page.evaluate("window.__postReuse || 'null'").expect("read");
    let post: Value = serde_json::from_str(&post_raw).expect("parse post-reuse");
    assert_eq!(post["ks"], serde_json::json!([]), "post: {post:#}");
    assert_eq!(post["onchangeNull"], true, "post: {post:#}");
    drop(page);

    // 2. Real V8 startup snapshot restore preserves Wave 6 native surface
    let snap = get_snapshot();
    let dom = browser_oxide::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut snap_rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            startup_snapshot: Some(snap),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let snap_raw = snap_rt
        .execute_script(
            r#"JSON.stringify({
                fetchNative: Function.prototype.toString.call(fetch) === 'function fetch() { [native code] }',
                xhrNative: Function.prototype.toString.call(XMLHttpRequest) === 'function XMLHttpRequest() { [native code] }',
                idbOk: indexedDB instanceof IDBFactory,
                cachesOk: caches instanceof CacheStorage,
                cookieStoreOk: cookieStore instanceof CookieStore,
                storageOk: navigator.storage instanceof StorageManager,
                noHookLeak: !('__bo_get_storage_manager' in globalThis)
                    && !('__bo_bind_storage_manager' in globalThis)
                    && !('__bo_storage_set_secure' in globalThis),
            })"#,
            None,
        )
        .expect("eval snapshot check");
    let snap_res: Value = serde_json::from_str(&snap_raw).expect("parse snap JSON");
    assert_eq!(snap_res["fetchNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["xhrNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["idbOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["cachesOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["cookieStoreOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["storageOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["noHookLeak"], true, "snap: {snap_res:#}");
    drop(snap_rt);

    // 3. 100-graph cyclic GC reclamation across Wave 6 wrappers
    let mut rt = new_clean_runtime("<!doctype html><html><body></body></html>");
    let count_live = |rt: &mut BrowserJsRuntime| {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let baseline = count_live(&mut rt);
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const xhr = new XMLHttpRequest();
                const up = xhr.upload;
                const bc = new BroadcastChannel('gc-' + i);
                bc.close();
                const kr = IDBKeyRange.bound(i, i + 10);
                const ve = new IDBVersionChangeEvent('upgradeneeded', { oldVersion: 0, newVersion: 1 });
                const cce = new CookieChangeEvent('change', { changed: [{ name: 'a', value: 'b' }] });
                const cyc = [xhr, up, bc, kr, ve, cce];
                xhr._cyc = cyc;
                up._cyc = cyc;
                bc._cyc = cyc;
                ve._cyc = cyc;
                cce._cyc = cyc;
            }
        })()"#,
        None,
    )
    .expect("alloc 100 cyclic Wave 6 graphs");

    let peak = count_live(&mut rt);
    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        scope.perform_microtask_checkpoint();
    }
    for _ in 0..6 {
        rt.collect_garbage();
    }
    let after_gc = count_live(&mut rt);
    assert!(
        peak >= baseline + 500,
        "expected substantial live Wave 6 wrappers (baseline={baseline}, peak={peak})"
    );
    assert!(
        after_gc <= baseline + 20,
        "Wave 6 cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after_gc})"
    );
}

#[tokio::test]
async fn wave6_cookie_store_security_and_cache_add_atomicity_regressions() {
    use browser_oxide::net::HttpClient;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1. CookieStore security: reject Set-Cookie attribute injection & cross-domain
    //    spoofing in BOTH set() and delete(), and preserve future `expires` as Max-Age
    //    in the net CookieJar (not downgraded to session cookie).
    let profile = chrome_160_windows();
    let client = HttpClient::shared(&profile).expect("shared HttpClient");
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://sub.example.com/app",
        profile,
    )
    .await
    .expect("build page");
    page.evaluate(
        r#"(async () => {
            const rejTypeErr = async (fn) => {
                try { await fn(); return false; } catch (e) { return e instanceof TypeError; }
            };
            let changeEvents = 0;
            cookieStore.addEventListener('change', () => { changeEvents++; });

            // Injection & cross-domain spoofing must reject in BOTH set() and delete()
            const setBadPath = await rejTypeErr(() => cookieStore.set({ name: 'a', value: '1', path: '/; HttpOnly; Domain=evil.com' }));
            const setBadDomain = await rejTypeErr(() => cookieStore.set({ name: 'a', value: '1', domain: 'evil.com' }));
            const setDotDomain = await rejTypeErr(() => cookieStore.set({ name: 'a', value: '1', domain: '.example.com' }));
            const setTldDomain = await rejTypeErr(() => cookieStore.set({ name: 'a', value: '1', domain: 'com' }));
            const setCtlDomain = await rejTypeErr(() => cookieStore.set({ name: 'a', value: '1', domain: 'example.com\r\nSet-Cookie: pwn=1' }));
            const delBadPath = await rejTypeErr(() => cookieStore.delete({ name: 'a', path: '/; Domain=evil.com' }));
            const delBadDomain = await rejTypeErr(() => cookieStore.delete({ name: 'a', domain: 'evil.com' }));
            const delBadName = await rejTypeErr(() => cookieStore.delete({ name: 'a; HttpOnly' }));

            // Rejected calls must NOT mutate __jsCookies or fire change events
            const cleanAfterRejects = changeEvents === 0 && document.cookie === '';

            // Valid parent-domain persistent cookie with future expires
            const futureMs = Date.now() + 3600_000;
            await cookieStore.set({
                name: 'persist_k',
                value: 'v42',
                domain: 'example.com',
                path: '/',
                expires: futureMs,
            });
            const gotPersist = await cookieStore.get('persist_k');

            globalThis.__secCookieOut = JSON.stringify({
                allRejected: setBadPath && setBadDomain && setDotDomain && setTldDomain
                    && setCtlDomain && delBadPath && delBadDomain && delBadName,
                cleanAfterRejects,
                changeEventsAfterSet: changeEvents,
                gotPersistVal: gotPersist ? gotPersist.value : null,
            });
        })()"#,
    )
    .expect("run cookie security probe");
    for _ in 0..30 {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(30))
            .await;
        if page
            .evaluate("typeof globalThis.__secCookieOut === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    let sec_raw = page
        .evaluate("globalThis.__secCookieOut || 'null'")
        .expect("read cookie security result");
    let sec: Value = serde_json::from_str(&sec_raw).expect("parse cookie security JSON");
    assert_eq!(sec["allRejected"], true, "sec: {sec:#}");
    assert_eq!(sec["cleanAfterRejects"], true, "sec: {sec:#}");
    assert_eq!(sec["changeEventsAfterSet"], 1, "sec: {sec:#}");
    assert_eq!(sec["gotPersistVal"], "v42", "sec: {sec:#}");

    // Verify the net CookieJar kept the persistent expiration (not session-only)
    // and never stored any injected/cross-domain cookies.
    let persisted_cookies = client.cookies().lock().await.export_cookies();
    let persist_entry = persisted_cookies
        .iter()
        .find(|c| c.name == "persist_k")
        .expect("persist_k present in net CookieJar");
    assert!(
        persist_entry.expires.is_some(),
        "future CookieStore expires must be persisted via Max-Age: {persist_entry:?}"
    );
    assert!(
        persisted_cookies
            .iter()
            .all(|c| c.name != "a" && c.name != "pwn"),
        "rejected cookies must not enter net CookieJar: {persisted_cookies:?}"
    );
    drop(page);

    // 2. Cache.put single-parse on streaming Response & Cache.add/addAll
    //    pre-validation (zero network hits on POST/bad scheme) + atomicity on 404.
    let post_hits = Arc::new(AtomicUsize::new(0));
    let get_hits = Arc::new(AtomicUsize::new(0));
    let post_hits_srv = Arc::clone(&post_hits);
    let get_hits_srv = Arc::clone(&get_hits);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind cache fixture");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let ph = Arc::clone(&post_hits_srv);
            let gh = Arc::clone(&get_hits_srv);
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                if method == "POST" {
                    ph.fetch_add(1, Ordering::SeqCst);
                } else {
                    gh.fetch_add(1, Ordering::SeqCst);
                }
                let (status, body) = match path {
                    "/ok1" => ("200 OK", "ok-one"),
                    "/ok2" => ("200 OK", "ok-two"),
                    _ => ("404 Not Found", "missing"),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    let base_url = format!("http://{addr}/");
    let cache_res = eval_async_json_at_url(
        &base_url,
        &format!(
            r#"
            const rejTypeErr = async (fn) => {{
                try {{ await fn(); return false; }} catch (e) {{ return e instanceof TypeError; }}
            }};
            const c = await caches.open('atomic-v1');

            // One-shot toString() object must be parsed ONCE even for streaming Response
            let toStrCalls = 0;
            const oneShotReq = {{
                toString() {{
                    toStrCalls++;
                    if (toStrCalls > 1) throw new Error('parsed twice!');
                    return '{base_url}stream-once';
                }}
            }};
            const rs = new ReadableStream({{
                start(ctrl) {{ ctrl.enqueue(new TextEncoder().encode('once-ok')); ctrl.close(); }}
            }});
            await c.put(oneShotReq, new Response(rs));
            const onceHit = await c.match('{base_url}stream-once');
            const onceText = onceHit ? await onceHit.text() : null;

            // Pre-validation: POST and ftp:// must reject BEFORE issuing fetch()
            const rejAddPost = await rejTypeErr(() => c.add(new Request('{base_url}ok1', {{ method: 'POST' }})));
            const rejAddAllPost = await rejTypeErr(() => c.addAll(['{base_url}ok1', new Request('{base_url}ok2', {{ method: 'POST' }})]));
            const rejAddFtp = await rejTypeErr(() => c.add('ftp://example.com/file'));

            // Atomicity: addAll([200, 404]) must NOT store /ok1 in the cache
            const rejPartial = await rejTypeErr(() => c.addAll(['{base_url}ok1', '{base_url}nope404']));
            const ok1AfterPartial = await c.match('{base_url}ok1');

            // Full 2xx addAll succeeds and stores both entries
            await c.addAll(['{base_url}ok1', '{base_url}ok2']);
            const ok1Text = await (await c.match('{base_url}ok1')).text();
            const ok2Text = await (await c.match('{base_url}ok2')).text();

            return {{
                toStrCalls,
                onceText,
                preValidated: rejAddPost && rejAddAllPost && rejAddFtp,
                atomicOn404: rejPartial && ok1AfterPartial === undefined,
                addAllOk: ok1Text === 'ok-one' && ok2Text === 'ok-two',
            }};
            "#
        ),
    )
    .await;
    assert_eq!(cache_res["toStrCalls"], 1, "cache_res: {cache_res:#}");
    assert_eq!(cache_res["onceText"], "once-ok", "cache_res: {cache_res:#}");
    assert_eq!(cache_res["preValidated"], true, "cache_res: {cache_res:#}");
    assert_eq!(cache_res["atomicOn404"], true, "cache_res: {cache_res:#}");
    assert_eq!(cache_res["addAllOk"], true, "cache_res: {cache_res:#}");
    assert_eq!(
        post_hits.load(Ordering::SeqCst),
        0,
        "Cache.add/addAll must never issue network POST before rejecting"
    );
    // Only 4 GETs should have hit the server: 2 from addAll([ok1, nope404]) + 2 from addAll([ok1, ok2]);
    // addAll([ok1, POST]) must NOT have fetched ok1!
    assert_eq!(
        get_hits.load(Ordering::SeqCst),
        4,
        "Cache.addAll pre-validation must reject before fetching earlier valid URLs"
    );
}
