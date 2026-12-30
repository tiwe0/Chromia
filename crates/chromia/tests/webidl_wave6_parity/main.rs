//! Native WebIDL Wave 6 parity: all 22 Networking & Storage interfaces
//! (`InterfaceId 152..=173`), 4 globals (`fetch`, `indexedDB`, `caches`,
//! `cookieStore`), `navigator.storage`, `[SecureContext]` gating, Window vs
//! DedicatedWorker exposure, child-realm identity, functional tests, snapshot
//! restore, cyclic GC reclamation, and Chrome 148 differential parity.

mod chrome_diff;
mod functional_tests;

use chromia::Page;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE6_WORKER_INTERFACES_JS: &str = r#"[
    'XMLHttpRequestEventTarget', 'XMLHttpRequestUpload', 'XMLHttpRequest',
    'WebSocket', 'EventSource', 'BroadcastChannel',
    'IDBFactory', 'IDBRequest', 'IDBOpenDBRequest', 'IDBDatabase',
    'IDBTransaction', 'IDBObjectStore', 'IDBIndex', 'IDBCursor',
    'IDBCursorWithValue', 'IDBKeyRange', 'IDBVersionChangeEvent',
    'Cache', 'CacheStorage', 'StorageManager'
]"#;

pub(crate) const WAVE6_WINDOW_ONLY_INTERFACES_JS: &str = r#"[
    'CookieStore', 'CookieChangeEvent'
]"#;

pub(crate) const WAVE6_ALL_22_INTERFACES_JS: &str = r#"[
    'XMLHttpRequestEventTarget', 'XMLHttpRequestUpload', 'XMLHttpRequest',
    'WebSocket', 'EventSource', 'BroadcastChannel',
    'IDBFactory', 'IDBRequest', 'IDBOpenDBRequest', 'IDBDatabase',
    'IDBTransaction', 'IDBObjectStore', 'IDBIndex', 'IDBCursor',
    'IDBCursorWithValue', 'IDBKeyRange', 'IDBVersionChangeEvent',
    'Cache', 'CacheStorage', 'StorageManager',
    'CookieStore', 'CookieChangeEvent'
]"#;

pub(crate) async fn eval_json_at_url(url: &str, script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_json(script_body: &str) -> Value {
    eval_json_at_url("https://example.com/app", script_body).await
}

pub(crate) async fn eval_async_json_at_url(url: &str, async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__probeOut = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__probeOut = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page
        .evaluate("globalThis.__probeOut || 'null'")
        .expect("read probe result");
    let envelope: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(
        envelope["ok"],
        Value::Bool(true),
        "async probe threw: {envelope}"
    );
    envelope["value"].clone()
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    eval_async_json_at_url("https://example.com/app", async_body).await
}

pub(crate) fn new_clean_runtime(html: &str) -> BrowserJsRuntime {
    let dom = chromia::html_parser::parse_html(html);
    BrowserJsRuntime::with_options(
        dom,
        chromia::js_runtime::runtime::BrowserRuntimeOptions {
            is_secure_context: true,
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn wave6_all_22_constructors_and_globals_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE6_ALL_22_INTERFACES_JS};
        const problems = [];
        for (const n of names) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc:' + JSON.stringify(gDesc));
            }}
            const ctorStr = Function.prototype.toString.call(C);
            if (ctorStr !== `function ${{n}}() {{ [native code] }}`) {{
                problems.push(n + ':ctor-toString:' + ctorStr);
            }}
            const p = C.prototype;
            if (!p) {{ problems.push(n + ':missing-prototype'); continue; }}
            const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
            if (!tagDesc || tagDesc.value !== n || tagDesc.writable !== false
                || tagDesc.enumerable !== false || tagDesc.configurable !== true) {{
                problems.push(n + ':bad-toStringTag:' + JSON.stringify(tagDesc));
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    const ms = Function.prototype.toString.call(d.value);
                    if (ms !== `function ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:method-toString:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (gs !== `function get ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:get-toString:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (ss !== `function set ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:set-toString:${{ss}}`);
                    }}
                }}
            }}
        }}
        // Native `fetch` non-constructable global function
        if (typeof fetch !== 'function' || Object.prototype.hasOwnProperty.call(fetch, 'prototype')) {{
            problems.push('fetch:bad-shape');
        }} else if (Function.prototype.toString.call(fetch) !== 'function fetch() {{ [native code] }}') {{
            problems.push('fetch:toString:' + Function.prototype.toString.call(fetch));
        }}
        // Native global accessors: indexedDB, caches, cookieStore
        for (const [prop, Ctor] of [['indexedDB', IDBFactory], ['caches', CacheStorage], ['cookieStore', CookieStore]]) {{
            const d = Object.getOwnPropertyDescriptor(globalThis, prop);
            if (!d || typeof d.get !== 'function' || d.set !== undefined || !d.enumerable || !d.configurable) {{
                problems.push(prop + ':bad-desc:' + JSON.stringify(d));
            }} else {{
                const gs = Function.prototype.toString.call(d.get);
                if (gs !== `function get ${{prop}}() {{ [native code] }}`) {{
                    problems.push(prop + ':get-toString:' + gs);
                }}
            }}
            const val = globalThis[prop];
            if (!(val instanceof Ctor) || globalThis[prop] !== val) {{
                problems.push(prop + ':bad-singleton');
            }}
        }}
        if (!(navigator.storage instanceof StorageManager) || navigator.storage !== navigator.storage) {{
            problems.push('navigator.storage:bad-singleton');
        }}
        for (const h of ['__bo_get_storage_manager', '__bo_bind_storage_manager', '__bo_storage_set_secure']) {{
            if (h in globalThis) problems.push('leaked-hook:' + h);
        }}
        return {{ count: names.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 22);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave6_prototype_chains_illegal_ctors_and_brand_checks() {
    let res = eval_async_json(
        r#"
        const expectedParents = {
            XMLHttpRequestEventTarget: EventTarget,
            XMLHttpRequestUpload: XMLHttpRequestEventTarget,
            XMLHttpRequest: XMLHttpRequestEventTarget,
            WebSocket: EventTarget,
            EventSource: EventTarget,
            BroadcastChannel: EventTarget,
            IDBFactory: Object,
            IDBRequest: EventTarget,
            IDBOpenDBRequest: IDBRequest,
            IDBDatabase: EventTarget,
            IDBTransaction: EventTarget,
            IDBObjectStore: Object,
            IDBIndex: Object,
            IDBCursor: Object,
            IDBCursorWithValue: IDBCursor,
            IDBKeyRange: Object,
            IDBVersionChangeEvent: Event,
            Cache: Object,
            CacheStorage: Object,
            StorageManager: Object,
            CookieStore: EventTarget,
            CookieChangeEvent: Event,
        };
        const chainErrors = [];
        for (const [name, parent] of Object.entries(expectedParents)) {
            const C = globalThis[name];
            if (Object.getPrototypeOf(C.prototype) !== parent.prototype) {
                chainErrors.push(name + ':proto-parent');
            }
            const expectedCtorProto = parent === Object ? Function.prototype : parent;
            if (Object.getPrototypeOf(C) !== expectedCtorProto) {
                chainErrors.push(name + ':ctor-parent');
            }
        }
        const illegalCtors = [
            'XMLHttpRequestEventTarget', 'XMLHttpRequestUpload',
            'IDBFactory', 'IDBRequest', 'IDBOpenDBRequest', 'IDBDatabase',
            'IDBTransaction', 'IDBObjectStore', 'IDBIndex', 'IDBCursor',
            'IDBCursorWithValue', 'IDBKeyRange',
            'Cache', 'CacheStorage', 'StorageManager', 'CookieStore',
        ];
        const illegalErrors = [];
        for (const n of illegalCtors) {
            try { new globalThis[n](); illegalErrors.push(n + ':did-not-throw'); }
            catch (e) { if (!(e instanceof TypeError)) illegalErrors.push(n + ':' + e.name); }
        }
        const constsOk = XMLHttpRequest.UNSENT === 0 && XMLHttpRequest.DONE === 4
            && WebSocket.CONNECTING === 0 && WebSocket.CLOSED === 3
            && EventSource.CONNECTING === 0 && EventSource.CLOSED === 2;
        const rejectTypeErr = async (fn) => {
            try { await fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const asyncBrandsOk = (await rejectTypeErr(() => Cache.prototype.match.call({}, 'https://example.com/')))
            && (await rejectTypeErr(() => CacheStorage.prototype.open.call({}, 'v1')))
            && (await rejectTypeErr(() => StorageManager.prototype.estimate.call({})))
            && (await rejectTypeErr(() => CookieStore.prototype.get.call({})));
        let syncBrandsOk = true;
        for (const fn of [
            () => Object.getOwnPropertyDescriptor(CookieStore.prototype, 'onchange').get.call({}),
            () => Object.getOwnPropertyDescriptor(CookieChangeEvent.prototype, 'changed').get.call({}),
            () => Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'readyState').get.call({}),
        ]) {
            try { fn(); syncBrandsOk = false; } catch (e) { if (!(e instanceof TypeError)) syncBrandsOk = false; }
        }
        return { chainErrors, illegalErrors, constsOk, asyncBrandsOk, syncBrandsOk };
        "#,
    )
    .await;
    assert_eq!(res["chainErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["illegalErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["constsOk"], true, "res: {res:#}");
    assert_eq!(res["asyncBrandsOk"], true, "res: {res:#}");
    assert_eq!(res["syncBrandsOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave6_insecure_context_hides_secure_only_apis() {
    let res = eval_json_at_url(
        "http://example.com/insecure",
        r#"
        const secureOnly = [
            'Cache', 'CacheStorage', 'caches', 'StorageManager',
            'CookieStore', 'CookieChangeEvent', 'cookieStore',
        ];
        const leakedSecure = secureOnly.filter(n => n in globalThis);
        const nonSecurePresent = [
            'XMLHttpRequestEventTarget', 'XMLHttpRequestUpload', 'XMLHttpRequest',
            'WebSocket', 'EventSource', 'BroadcastChannel',
            'IDBFactory', 'IDBRequest', 'IDBOpenDBRequest', 'IDBDatabase',
            'IDBTransaction', 'IDBObjectStore', 'IDBIndex', 'IDBCursor',
            'IDBCursorWithValue', 'IDBKeyRange', 'IDBVersionChangeEvent',
        ].every(n => typeof globalThis[n] === 'function');
        return {
            isSecure: globalThis.isSecureContext,
            leakedSecure,
            navStorageUndef: navigator.storage === undefined,
            nonSecurePresent,
            fetchPresent: typeof fetch === 'function',
            idbPresent: indexedDB instanceof IDBFactory,
        };
        "#,
    )
    .await;
    assert_eq!(res["isSecure"], false, "res: {res:#}");
    assert_eq!(res["leakedSecure"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["navStorageUndef"], true, "res: {res:#}");
    assert_eq!(res["nonSecurePresent"], true, "res: {res:#}");
    assert_eq!(res["fetchPresent"], true, "res: {res:#}");
    assert_eq!(res["idbPresent"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave6_worker_exposure_and_window_only_exclusion() {
    let script = format!(
        r#"
        const workerSrc = `
            (async () => {{
                const expectedIfaces = {WAVE6_WORKER_INTERFACES_JS};
                const excludedIfaces = [...{WAVE6_WINDOW_ONLY_INTERFACES_JS}, 'cookieStore'];
                const missingIfaces = expectedIfaces.filter(n => typeof self[n] !== 'function');
                const nonNativeIfaces = expectedIfaces.filter(n =>
                    typeof self[n] === 'function'
                    && Function.prototype.toString.call(self[n]) !== 'function ' + n + '() {{ [native code] }}'
                );
                const leakedWindowOnly = excludedIfaces.filter(n => n in self);

                const c = await caches.open('w6-worker');
                await c.put('https://example.com/w', new Response('worker-cached'));
                const hit = await caches.match('https://example.com/w');
                const hitText = hit ? await hit.text() : null;
                const est = await navigator.storage.estimate();

                postMessage(JSON.stringify({{
                    missingIfaces,
                    nonNativeIfaces,
                    leakedWindowOnly,
                    fetchNative: typeof fetch === 'function' && Function.prototype.toString.call(fetch) === 'function fetch() {{ [native code] }}',
                    idbOk: self.indexedDB instanceof IDBFactory,
                    cachesOk: self.caches instanceof CacheStorage && hitText === 'worker-cached',
                    storageOk: self.navigator.storage instanceof StorageManager && est.usageDetails.caches > 0,
                    noHookLeak: !('__bo_get_storage_manager' in self) && !('__bo_bind_storage_manager' in self),
                }}));
            }})().catch(e => postMessage(JSON.stringify({{ err: String(e && e.stack || e) }})));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], {{ type: 'text/javascript' }}));
        return await new Promise((resolve, reject) => {{
            const w = new Worker(url);
            w.onmessage = (e) => {{
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            }};
            w.onerror = (e) => reject(e);
        }});
        "#
    );
    let res = eval_async_json(&script).await;
    assert_eq!(res["err"], Value::Null, "worker threw: {res:#}");
    assert_eq!(
        res["missingIfaces"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(
        res["nonNativeIfaces"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(
        res["leakedWindowOnly"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(res["fetchNative"], true, "worker: {res:#}");
    assert_eq!(res["idbOk"], true, "worker: {res:#}");
    assert_eq!(res["cachesOk"], true, "worker: {res:#}");
    assert_eq!(res["storageOk"], true, "worker: {res:#}");
    assert_eq!(res["noHookLeak"], true, "worker: {res:#}");
}

#[tokio::test]
async fn wave6_child_realms_expose_all_22_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave5(scope, false);
    webidl::install_wave6(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_22: &[&str] = &[
        "XMLHttpRequestEventTarget",
        "XMLHttpRequestUpload",
        "XMLHttpRequest",
        "WebSocket",
        "EventSource",
        "BroadcastChannel",
        "IDBFactory",
        "IDBRequest",
        "IDBOpenDBRequest",
        "IDBDatabase",
        "IDBTransaction",
        "IDBObjectStore",
        "IDBIndex",
        "IDBCursor",
        "IDBCursorWithValue",
        "IDBKeyRange",
        "IDBVersionChangeEvent",
        "Cache",
        "CacheStorage",
        "StorageManager",
        "CookieStore",
        "CookieChangeEvent",
    ];
    for &name in ALL_22 {
        let k = v8::String::new(scope, name).unwrap();
        let p_ctor = parent_global.get(scope, k.into()).unwrap();
        let c_ctor = child_global.get(scope, k.into()).unwrap();
        assert!(c_ctor.is_function(), "child realm missing {name}");
        assert_ne!(p_ctor, c_ctor, "child realm {name} must be realm-distinct");
    }

    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    let probe = v8::String::new(
        cs,
        r#"(() => {
            const xhr = new XMLHttpRequest();
            const ev = new CookieChangeEvent('change');
            const kr = IDBKeyRange.only(42);
            return (xhr instanceof XMLHttpRequest)
                && (xhr instanceof XMLHttpRequestEventTarget)
                && (xhr.upload instanceof XMLHttpRequestUpload)
                && (ev instanceof CookieChangeEvent)
                && (ev instanceof Event)
                && (kr instanceof IDBKeyRange) && kr.includes(42)
                && (caches instanceof CacheStorage)
                && (cookieStore instanceof CookieStore)
                && (indexedDB instanceof IDBFactory)
                && typeof fetch === 'function';
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 6 operations failed"
    );
}
