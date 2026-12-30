//! Native WebIDL Wave 2 parity, Window/Worker exposure, child-realm identity,
//! and Performance functional/GC test suite (all 28 Wave 2 interfaces).

mod chrome_diff;
mod perf_tests;

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE2_WINDOW_INTERFACES_JS: &str = r#"[
    'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
    'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
    'MessageChannel', 'MessagePort',
    'History', 'Location', 'Storage', 'StorageEvent',
    'MutationObserver', 'MutationRecord',
    'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize',
    'IntersectionObserver', 'IntersectionObserverEntry',
    'Performance', 'PerformanceEntry', 'PerformanceMark', 'PerformanceMeasure',
    'PerformanceResourceTiming', 'PerformanceNavigationTiming',
    'PerformanceObserver', 'PerformanceObserverEntryList'
]"#;

pub(crate) async fn eval_json(script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='box'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='box'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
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

// ============================================================================
// Offline Wave 2 Native Surface Audit (all 28 interfaces + 2 legacy aliases)
// ============================================================================

#[tokio::test]
async fn wave2_all_28_constructors_and_methods_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE2_WINDOW_INTERFACES_JS};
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
        // Verify PerformanceObserver.supportedEntryTypes is a native static getter
        const setDesc = Object.getOwnPropertyDescriptor(PerformanceObserver, 'supportedEntryTypes');
        if (!setDesc || typeof setDesc.get !== 'function' || !setDesc.enumerable || !setDesc.configurable) {{
            problems.push('PerformanceObserver.supportedEntryTypes:bad-desc');
        }} else {{
            const s = Function.prototype.toString.call(setDesc.get);
            if (s !== 'function get supportedEntryTypes() {{ [native code] }}') {{
                problems.push('PerformanceObserver.supportedEntryTypes:toString:' + s);
            }}
        }}
        // Verify legacy Window aliases point to the exact native constructors
        if (globalThis.WebKitCSSMatrix !== globalThis.DOMMatrix) {{
            problems.push('WebKitCSSMatrix!==DOMMatrix');
        }}
        if (globalThis.WebKitMutationObserver !== globalThis.MutationObserver) {{
            problems.push('WebKitMutationObserver!==MutationObserver');
        }}
        return {{ count: names.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 28);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave2_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE2_WINDOW_INTERFACES_JS};
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                globalThis.__extTarget = fn;
                eval('class __Sub extends globalThis.__extTarget {{}}');
                leaks.push(label + ':unexpectedly-constructable');
            }} catch (e) {{
                const msg = String(e && e.message || '');
                if (!msg.includes('[native code]') || msg.includes('=>')
                    || msg.includes('_chromia') || msg.includes('WeakMap')
                    || msg.includes('ops.')) {{
                    leaks.push(label + ':source-leak:' + msg);
                }}
            }} finally {{
                delete globalThis.__extTarget;
            }}
        }};
        for (const n of names) {{
            const p = globalThis[n].prototype;
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    checkNonCtor(`${{n}}.prototype.${{k}}`, d.value);
                    break;
                }}
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.get === 'function') {{
                    checkNonCtor(`${{n}}.prototype.get_${{k}}`, d.get);
                    break;
                }}
            }}
        }}
        // Constructable interfaces must support genuine `class extends` subclassing.
        class MyRect extends DOMRect {{}}
        class MyPoint extends DOMPoint {{}}
        class MyMatrix extends DOMMatrix {{}}
        class MyQuad extends DOMQuad {{}}
        class MyChannel extends MessageChannel {{}}
        class MyStorageEv extends StorageEvent {{}}
        class MyMark extends PerformanceMark {{}}
        class MyPO extends PerformanceObserver {{}}
        class MyMO extends MutationObserver {{}}
        return {{
            leaks,
            subRect: new MyRect(1, 2, 3, 4).right === 4,
            subPoint: new MyPoint(2, 3, 4, 1).z === 4,
            subMatrix: new MyMatrix().isIdentity === true,
            subQuad: new MyQuad().p1 instanceof DOMPoint,
            subChannel: new MyChannel().port1 instanceof MessagePort,
            subStorageEv: new MyStorageEv('storage', {{ key: 'k' }}) instanceof Event,
            subMark: new MyMark('m1', {{ startTime: 5 }}) instanceof PerformanceEntry,
            subPO: new MyPO(() => {{}}) instanceof PerformanceObserver,
            subMO: new MyMO(() => {{}}) instanceof MutationObserver,
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    assert_eq!(res["subRect"], true);
    assert_eq!(res["subPoint"], true);
    assert_eq!(res["subMatrix"], true);
    assert_eq!(res["subQuad"], true);
    assert_eq!(res["subChannel"], true);
    assert_eq!(res["subStorageEv"], true);
    assert_eq!(res["subMark"], true);
    assert_eq!(res["subPO"], true);
    assert_eq!(res["subMO"], true);
}

#[tokio::test]
async fn wave2_prototype_chains_and_brand_checks() {
    let script = r#"
        const chains = {
            domRect: Object.getPrototypeOf(DOMRect.prototype) === DOMRectReadOnly.prototype
                && Object.getPrototypeOf(DOMRect) === DOMRectReadOnly,
            domPoint: Object.getPrototypeOf(DOMPoint.prototype) === DOMPointReadOnly.prototype
                && Object.getPrototypeOf(DOMPoint) === DOMPointReadOnly,
            domMatrix: Object.getPrototypeOf(DOMMatrix.prototype) === DOMMatrixReadOnly.prototype
                && Object.getPrototypeOf(DOMMatrix) === DOMMatrixReadOnly,
            msgPort: Object.getPrototypeOf(MessagePort.prototype) === EventTarget.prototype
                && Object.getPrototypeOf(MessagePort) === EventTarget,
            storageEv: Object.getPrototypeOf(StorageEvent.prototype) === Event.prototype
                && Object.getPrototypeOf(StorageEvent) === Event,
            perf: Object.getPrototypeOf(Performance.prototype) === EventTarget.prototype
                && Object.getPrototypeOf(Performance) === EventTarget,
            perfMark: Object.getPrototypeOf(PerformanceMark.prototype) === PerformanceEntry.prototype
                && Object.getPrototypeOf(PerformanceMark) === PerformanceEntry,
            perfMeasure: Object.getPrototypeOf(PerformanceMeasure.prototype) === PerformanceEntry.prototype
                && Object.getPrototypeOf(PerformanceMeasure) === PerformanceEntry,
            perfRes: Object.getPrototypeOf(PerformanceResourceTiming.prototype) === PerformanceEntry.prototype
                && Object.getPrototypeOf(PerformanceResourceTiming) === PerformanceEntry,
            perfNav: Object.getPrototypeOf(PerformanceNavigationTiming.prototype) === PerformanceResourceTiming.prototype
                && Object.getPrototypeOf(PerformanceNavigationTiming) === PerformanceResourceTiming,
        };
        const nonConstructables = [
            'MessagePort', 'History', 'Location', 'Storage',
            'MutationRecord', 'ResizeObserverEntry', 'ResizeObserverSize',
            'IntersectionObserverEntry',
            'Performance', 'PerformanceEntry', 'PerformanceMeasure',
            'PerformanceResourceTiming', 'PerformanceNavigationTiming',
            'PerformanceObserverEntryList',
        ];
        const illegalCtorOk = {};
        for (const n of nonConstructables) {
            try { new globalThis[n](); illegalCtorOk[n] = false; }
            catch (e) { illegalCtorOk[n] = e instanceof TypeError; }
        }
        const brandChecks = {};
        const checkBrand = (label, fn) => {
            try { fn(); brandChecks[label] = false; }
            catch (e) { brandChecks[label] = e instanceof TypeError; }
        };
        checkBrand('DOMRect.x', () => Object.getOwnPropertyDescriptor(DOMRectReadOnly.prototype, 'x').get.call({}));
        checkBrand('MessagePort.postMessage', () => MessagePort.prototype.postMessage.call({}, 'x'));
        checkBrand('History.pushState', () => History.prototype.pushState.call({}, null, ''));
        checkBrand('Storage.getItem', () => Storage.prototype.getItem.call({}, 'k'));
        checkBrand('MutationObserver.disconnect', () => MutationObserver.prototype.disconnect.call({}));
        checkBrand('Performance.now', () => Performance.prototype.now.call({}));
        checkBrand('PerformanceEntry.name', () => Object.getOwnPropertyDescriptor(PerformanceEntry.prototype, 'name').get.call({}));
        checkBrand('PerformanceObserver.disconnect', () => PerformanceObserver.prototype.disconnect.call({}));
        return { chains, illegalCtorOk, brandChecks };
    "#;
    let res = eval_json(script).await;
    for (k, v) in res["chains"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "chain failed for {k}: {res:#}");
    }
    for (k, v) in res["illegalCtorOk"].as_object().unwrap() {
        assert_eq!(
            v,
            &Value::Bool(true),
            "illegal ctor check failed for {k}: {res:#}"
        );
    }
    for (k, v) in res["brandChecks"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "brand check failed for {k}: {res:#}");
    }
}

#[tokio::test]
async fn wave2_child_realms_expose_all_28_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_28: &[&str] = &[
        "DOMRectReadOnly",
        "DOMRect",
        "DOMPointReadOnly",
        "DOMPoint",
        "DOMMatrixReadOnly",
        "DOMMatrix",
        "DOMQuad",
        "MessageChannel",
        "MessagePort",
        "History",
        "Location",
        "Storage",
        "StorageEvent",
        "MutationObserver",
        "MutationRecord",
        "ResizeObserver",
        "ResizeObserverEntry",
        "ResizeObserverSize",
        "IntersectionObserver",
        "IntersectionObserverEntry",
        "Performance",
        "PerformanceEntry",
        "PerformanceMark",
        "PerformanceMeasure",
        "PerformanceResourceTiming",
        "PerformanceNavigationTiming",
        "PerformanceObserver",
        "PerformanceObserverEntryList",
    ];
    for &name in ALL_28 {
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
            const r = new DOMRect(1, 2, 10, 20);
            const p = new DOMPoint(3, 4);
            const m = new DOMMatrix().translate(5, 6);
            const ch = new MessageChannel();
            const mk = performance.mark('child_m1', { startTime: 12.5, detail: { ok: 1 } });
            const ms = performance.measure('child_ms', 'child_m1');
            return r.right === 11 && r.bottom === 22
                && p.x === 3 && m.e === 5 && m.f === 6
                && (ch.port1 instanceof MessagePort)
                && (performance instanceof Performance)
                && (performance instanceof EventTarget)
                && (mk instanceof PerformanceMark)
                && (ms instanceof PerformanceMeasure)
                && mk.detail.ok === 1
                && performance.getEntriesByType('mark').length === 1;
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 2 native operations failed"
    );
}

#[tokio::test]
async fn wave2_worker_isolation_exposes_only_worker_interfaces() {
    let res = eval_async_json(
        r#"
        const workerSrc = `
            const expectedPresent = [
                'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
                'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
                'MessageChannel', 'MessagePort',
                'Performance', 'PerformanceEntry', 'PerformanceMark', 'PerformanceMeasure',
                'PerformanceResourceTiming', 'PerformanceObserver', 'PerformanceObserverEntryList',
            ];
            const expectedAbsent = [
                'History', 'Location', 'Storage', 'StorageEvent',
                'MutationObserver', 'MutationRecord', 'WebKitMutationObserver',
                'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize',
                'IntersectionObserver', 'IntersectionObserverEntry',
                'PerformanceNavigationTiming', 'WebKitCSSMatrix',
            ];
            const missing = expectedPresent.filter(n => typeof self[n] !== 'function');
            const leaked = expectedAbsent.filter(n => typeof self[n] !== 'undefined');
            const perfOk = (self.performance instanceof Performance)
                && (self.performance instanceof EventTarget)
                && typeof self.performance.now() === 'number'
                && typeof self.performance.timeOrigin === 'number'
                && typeof self.performance.timing === 'undefined'
                && typeof self.performance.navigation === 'undefined'
                && typeof self.performance.eventCounts === 'undefined'
                && self.performance.mark('wm').entryType === 'mark'
                && self.performance.getEntriesByType('mark').length === 1
                && Array.isArray(PerformanceObserver.supportedEntryTypes)
                && !PerformanceObserver.supportedEntryTypes.includes('navigation');
            const geomOk = new DOMRect(1, 2, 3, 4).bottom === 6;
            const ch = new MessageChannel();
            const chanOk = (ch.port1 instanceof MessagePort) && (ch.port2 instanceof MessagePort);
            postMessage(JSON.stringify({ missing, leaked, perfOk, geomOk, chanOk }));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
        return await new Promise((resolve, reject) => {
            const w = new Worker(url);
            w.onmessage = (e) => {
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            };
            w.onerror = (e) => reject(e);
        });
        "#,
    )
    .await;
    assert_eq!(
        res["missing"],
        serde_json::json!([]),
        "worker missing interfaces: {res:#}"
    );
    assert_eq!(
        res["leaked"],
        serde_json::json!([]),
        "worker leaked Window-only interfaces: {res:#}"
    );
    assert_eq!(res["perfOk"], true, "worker perf check failed: {res:#}");
    assert_eq!(res["geomOk"], true, "worker geometry check failed: {res:#}");
    assert_eq!(res["chanOk"], true, "worker channel check failed: {res:#}");
}
