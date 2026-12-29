//! Wave 10: Final Zero-JS Native Sweep parity suite.
//!
//! Verifies:
//! 1. **Zero `.js` files** anywhere under `crates/chromia/src/` (both
//!    `src/js_runtime/js/` and `src/js/` deleted completely).
//! 2. **Zero-`BOOTSTRAP_JS` V8 snapshot** build & restore with full native
//!    WebIDL + table-driven surface stubs + `NodeFilter` + Window `on*` slots +
//!    child iframe realm isolation.
//! 3. **Zero internal leaks** (`Deno`, `__chromia`, legacy `__bo_*` hooks) in
//!    Window, DedicatedWorker, and child iframe realms, native
//!    `Function.prototype.toString` across all realms, `Symbol.for` stealth
//!    slots, `[SecureContext]` HTTP↔HTTPS warm-reuse restoration, and
//!    `__markGlobalsBaseline` / `__resetPageGlobals` sweep.
//! 4. **Native Rust/V8 humanized input** (`Page::install_humanize`) emitting
//!    trusted `mousemove` / `wheel` / `click` events into `__bo_input_events`.
//! 5. **100-realm cyclic GC reclamation** covering native WebIDL + Wave 10
//!    surface stubs.
//! 6. **Full Chrome 148 Differential Parity Scorecard** (`chrome_diff`,
//!    `#[ignore]`) across Secure Window (~960), Insecure `data:` (~735), and
//!    DedicatedWorker (~298).

mod chrome_diff;

use chromia::html_parser::parse_html;
use chromia::js_runtime::extensions::stealth_ext::StealthState;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::snapshot::get_snapshot;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::stealth::presets::{chrome_160_windows, iphone_15_pro_safari_18};
use chromia::Page;
use deno_core::v8;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn collect_js_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_js_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("js") {
            out.push(path);
        }
    }
}

pub(crate) async fn eval_async_json_at_url(url: &str, async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head></head><body></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__w10Out = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__w10Out = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    for _ in 0..80 {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(50))
            .await;
        if page
            .evaluate("typeof globalThis.__w10Out === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    let raw = page
        .evaluate("globalThis.__w10Out || '{\"ok\":false,\"err\":\"timeout\"}'")
        .expect("read __w10Out");
    let env: Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad JSON ({e}): {raw}"));
    assert_eq!(env["ok"], true, "async probe threw: {}", env["err"]);
    env["value"].clone()
}

#[test]
fn wave10_zero_js_files_in_chromia_src() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut js_files = Vec::new();
    collect_js_files(&src_dir, &mut js_files);
    assert!(
        js_files.is_empty(),
        "Wave 10 Zero-JS invariant violated — found .js files under crates/chromia/src/: {js_files:?}"
    );
    assert!(
        !src_dir.join("js_runtime/js").exists(),
        "crates/chromia/src/js_runtime/js/ must be deleted"
    );
    assert!(
        !src_dir.join("js").exists(),
        "crates/chromia/src/js/ must be deleted"
    );
}

#[tokio::test]
async fn wave10_zero_bootstrap_js_snapshot_build_and_restore() {
    let snap = get_snapshot();
    assert!(!snap.is_empty(), "zero-BOOTSTRAP_JS snapshot must build");

    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://snap.example/app").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            startup_snapshot: Some(snap),
            ..Default::default()
        },
    );

    let script = r#"JSON.stringify((() => {
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const cw = f.contentWindow;
        const stubNames = [
            'Animation', 'DocumentTimeline', 'USB', 'HID', 'Serial',
            'Worklet', 'AudioWorkletNode', 'CSSPseudoElement', 'VTTCue',
            'PresentationRequest', 'NavigationHistoryEntry', 'SpeechRecognitionErrorEvent'
        ];
        const stubsNative = stubNames.every((n) => {
            const C = window[n];
            return typeof C === 'function'
                && Function.prototype.toString.call(C) === `function ${n}() { [native code] }`;
        });
        const nfOk = typeof NodeFilter === 'function'
            && NodeFilter.prototype === undefined
            && NodeFilter.FILTER_ACCEPT === 1
            && NodeFilter.FILTER_REJECT === 2
            && NodeFilter.FILTER_SKIP === 3
            && NodeFilter.SHOW_ALL === 0xFFFFFFFF
            && NodeFilter.SHOW_ELEMENT === 1
            && NodeFilter.SHOW_TEXT === 4;
        const aliasesOk = webkitURL === URL && webkitMediaStream === MediaStream;
        const onSlotsOk = ('onanimationend' in window) && window.onanimationend === null
            && ('onpointerdown' in window) && window.onpointerdown === null
            && ('onfocus' in window) && window.onfocus === null;
        return {
            winOk: window instanceof Window && window instanceof EventTarget,
            navOk: navigator instanceof Navigator && navigator.serviceWorker instanceof ServiceWorkerContainer,
            intlOk: Intl.DateTimeFormat().resolvedOptions().timeZone === 'America/New_York',
            stubsNative,
            nfOk,
            aliasesOk,
            onSlotsOk,
            noDeno: typeof Deno === 'undefined' && typeof cw.Deno === 'undefined',
            childDistinct: cw.Window !== Window
                && cw.Navigator !== Navigator
                && cw.Animation !== Animation
                && cw.NodeFilter !== NodeFilter,
        };
    })())"#;
    let raw = rt.execute_script(script, None).expect("snapshot eval");
    let v: Value = serde_json::from_str(&raw).expect("parse snapshot json");
    for (k, val) in v.as_object().unwrap() {
        assert_eq!(val, &Value::Bool(true), "snapshot.{k}: {v:#}");
    }
}

#[tokio::test]
async fn wave10_zero_internal_leaks_and_warm_reuse_baseline_sweep() {
    // 1. Window + DedicatedWorker + Child Iframe zero-leak & native FP.toString parity
    let res = eval_async_json_at_url(
        "https://clean.example/app",
        r#"
        const forbidden = [
            'Deno', '__chromia', '__bo_bind_mo_notify',
            '__bo_crypto_set_secure', '__bo_caches_set_secure', '__bo_webgpu_set_secure',
            '__bo_get_storage_manager', '__bo_get_gpu', '__bo_wire_serialize',
        ];
        const checkLeaks = (root) => forbidden.filter((k) => typeof root[k] !== 'undefined');
        const enumKeys = [];
        for (const k in window) enumKeys.push(k);
        const enumInternalLeak = enumKeys.some((k) => k === '_chromia' || k === '__chromia' || k.startsWith('__bo_'));

        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const cw = f.contentWindow;

        const wSrc = `
            const forbidden = ${JSON.stringify(forbidden)};
            const leaks = forbidden.filter((k) => typeof self[k] !== 'undefined');
            const sym = Symbol.for('__chromia_native__');
            const tagged = function dummy() { return 42; };
            tagged[sym] = 'dummy';
            self.postMessage({
                leaks,
                fpNative: Function.prototype.toString.call(Function.prototype.toString) === 'function toString() { [native code] }',
                tagMaskWorks: Function.prototype.toString.call(tagged) === 'function dummy() { [native code] }',
                hasAnimation: typeof self.Animation !== 'undefined',
                hasUsb: typeof self.USB === 'function',
            });
        `;
        const wu = URL.createObjectURL(new Blob([wSrc], { type: 'application/javascript' }));
        const workerRes = await new Promise((resolve, reject) => {
            const w = new Worker(wu);
            w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(wu); resolve(e.data); };
            w.onerror = (e) => { w.terminate(); reject(new Error(e.message || 'worker err')); };
        });

        const randFn = globalThis[Symbol.for('__chromia_behavior_rand__')];
        const keyFn = globalThis[Symbol.for('__chromia_keystroke_schedule__')];
        const randVal = typeof randFn === 'function' ? randFn() : -1;
        const keySched = typeof keyFn === 'function' ? keyFn('abcd') : null;

        return {
            winLeaks: checkLeaks(window),
            iframeLeaks: checkLeaks(cw),
            enumInternalLeak,
            workerRes,
            randOk: typeof randVal === 'number' && randVal >= 0 && randVal < 1,
            keySchedOk: Array.isArray(keySched) && keySched.length === 4,
            fpNativeWin: Function.prototype.toString.call(Function.prototype.toString) === 'function toString() { [native code] }',
            fpNativeIframe: cw.Function.prototype.toString.call(cw.Function.prototype.toString) === 'function toString() { [native code] }',
        };
        "#,
    )
    .await;

    assert_eq!(res["winLeaks"].as_array().unwrap().len(), 0, "{res:#}");
    assert_eq!(res["iframeLeaks"].as_array().unwrap().len(), 0, "{res:#}");
    assert_eq!(res["enumInternalLeak"], false, "{res:#}");
    assert_eq!(
        res["workerRes"]["leaks"].as_array().unwrap().len(),
        0,
        "{res:#}"
    );
    assert_eq!(res["workerRes"]["fpNative"], true, "{res:#}");
    assert_eq!(res["workerRes"]["tagMaskWorks"], true, "{res:#}");
    assert_eq!(res["workerRes"]["hasAnimation"], false, "{res:#}");
    assert_eq!(res["workerRes"]["hasUsb"], true, "{res:#}");
    assert_eq!(res["randOk"], true, "{res:#}");
    assert_eq!(res["keySchedOk"], true, "{res:#}");
    assert_eq!(res["fpNativeWin"], true, "{res:#}");
    assert_eq!(res["fpNativeIframe"], true, "{res:#}");

    // 2. Warm reuse: baseline sweep + [SecureContext] true -> false -> true round-trip
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://reuse.example/").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let sweep_raw = rt
        .execute_script(
            r#"JSON.stringify((() => {
                globalThis.__markGlobalsBaseline();
                globalThis.__pageAuthoredLeak = { x: 1 };
                window.onanimationend = () => {};
                globalThis.__resetPageGlobals();
                return {
                    leakGone: !('__pageAuthoredLeak' in globalThis),
                    engineKept: typeof Animation === 'function' && typeof NodeFilter === 'function',
                    onReset: ('onanimationend' in window) && window.onanimationend === null,
                    scInitiallyPresent: typeof USB === 'function' && typeof Worklet === 'function' && typeof CSSPseudoElement === 'function',
                };
            })())"#,
            None,
        )
        .expect("baseline sweep");
    let sweep: Value = serde_json::from_str(&sweep_raw).expect("parse sweep");
    for (k, val) in sweep.as_object().unwrap() {
        assert_eq!(val, &Value::Bool(true), "sweep.{k}: {sweep:#}");
    }

    // Transition secure -> insecure -> secure
    for (is_sec, expected) in [(false, "undefined"), (true, "function")] {
        {
            let inner = rt.inner();
            inner
                .op_state()
                .borrow_mut()
                .borrow_mut::<StealthState>()
                .is_secure_context = is_sec;
            let ctx = inner.main_context();
            v8::scope_with_context!(scope, inner.v8_isolate(), &ctx);
            webidl::reset_for_reuse(scope);
        }
        let raw = rt
            .execute_script(
                "JSON.stringify({ usb: typeof USB, worklet: typeof Worklet, csspe: typeof CSSPseudoElement })",
                None,
            )
            .expect("sc check");
        let v: Value = serde_json::from_str(&raw).expect("parse sc check");
        for k in ["usb", "worklet", "csspe"] {
            assert_eq!(v[k], expected, "is_sec={is_sec} {k}: {v:#}");
        }
    }
}

#[tokio::test]
async fn wave10_native_humanize_emits_trusted_events() {
    let html = r#"<!doctype html><html><head><title>w10</title></head><body>
        <main><input id="q" type="text" /><button id="b">Go</button></main>
        <script>
            globalThis.__w10Mouse = [];
            document.addEventListener('mousemove', (e) => {
                globalThis.__w10Mouse.push({ trusted: e.isTrusted, x: e.clientX, y: e.clientY });
            });
        </script>
    </body></html>"#;
    let mut page =
        Page::from_html_with_url(html, "https://human.example/", Some(chrome_160_windows()))
            .await
            .expect("build page");
    page.install_humanize();
    for _ in 0..35 {
        let _ = page
            .event_loop()
            .run_until_idle(Duration::from_millis(20))
            .await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let raw = page
        .evaluate(
            r#"JSON.stringify((() => {
                const ev = globalThis.__bo_input_events;
                const mm = globalThis.__w10Mouse || [];
                return {
                    present: Boolean(ev),
                    tapMouse: ev ? ev.mouse.length : 0,
                    mmCount: mm.length,
                    trustedOk: mm.length > 0 && mm.every((e) => e.trusted === true),
                };
            })())"#,
        )
        .expect("read humanize events");
    let v: Value = serde_json::from_str(&raw).expect("parse humanize json");
    assert_eq!(v["present"], true, "{v:#}");
    assert!(
        v["tapMouse"].as_u64().unwrap_or(0) >= 5,
        "native humanize tap must record >=5 mouse entries: {v:#}"
    );
    assert!(
        v["mmCount"].as_u64().unwrap_or(0) >= 5,
        "native humanize must emit >=5 mousemove events: {v:#}"
    );
    assert_eq!(v["trustedOk"], true, "{v:#}");
}

#[tokio::test]
async fn wave10_100_cyclic_realms_and_surface_stubs_reclaim_on_gc() {
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://gc10.example/app").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );

    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };

    let alloc_js = r#"(() => {
        for (let i = 0; i < 100; i++) {
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const cw = f.contentWindow;
            cw.__cycle = { cw, f, anim: cw.Animation, nf: cw.NodeFilter, nav: cw.navigator, d: new cw.Date() };
            f.__cycle = cw;
            f.remove();
        }
        return window.length;
    })()"#;
    let remaining = rt.execute_script(alloc_js, None).expect("alloc 100 realms");
    assert_eq!(remaining, "0", "all 100 detached iframes must unregister");

    rt.execute_script(
        "if (typeof __resetDomRegistries === 'function') __resetDomRegistries();",
        None,
    )
    .expect("reset dom registries");
    rt.reset_webidl_for_reuse();
    for _ in 0..6 {
        rt.collect_garbage();
    }

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 8,
        "100 detached cyclic Wave 10 realms leaked native handles (baseline={baseline}, after_gc={after_gc})"
    );
}

#[tokio::test]
async fn wave10_post_script_cleanup_preserves_page_polyfills_and_ios_sc_transition() {
    // 1. Page inline `<script>` polyfills / monkey-patches on `[SecureContext]`
    //    APIs must survive post-script cleanup (`run_stealth_cleanup`) through
    //    DOMContentLoaded and post-load while residual internals stay absent.
    let html = r#"<!doctype html><html><head><title>polyfill</title></head><body>
        <script>
            const origUuid = Crypto.prototype.randomUUID;
            Crypto.prototype.randomUUID = function wrappedUuid() {
                return 'polyfill-' + origUuid.call(this).length;
            };
            const OrigPR = window.PaymentRequest;
            window.PaymentRequest = function WrappedPR() { return { wrapped: true, orig: OrigPR }; };
            globalThis.__dclSeen = null;
            document.addEventListener('DOMContentLoaded', () => {
                globalThis.__dclSeen = {
                    uuid: crypto.randomUUID(),
                    prWrapped: new window.PaymentRequest().wrapped === true,
                    noDeno: typeof Deno === 'undefined',
                };
            });
        </script>
    </body></html>"#;
    let mut page = Page::with_profile(html, "https://polyfill.example/", chrome_160_windows())
        .await
        .expect("build https polyfill page");
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(100))
        .await;
    let raw = page
        .evaluate(
            r#"JSON.stringify({
                postUuid: crypto.randomUUID(),
                postPrWrapped: new window.PaymentRequest().wrapped === true,
                dclSeen: globalThis.__dclSeen,
                noDeno: typeof Deno === 'undefined',
            })"#,
        )
        .expect("eval polyfill check");
    let v: Value = serde_json::from_str(&raw).expect("parse polyfill json");
    assert_eq!(v["postUuid"], "polyfill-36", "{v:#}");
    assert_eq!(v["postPrWrapped"], true, "{v:#}");
    assert_eq!(v["noDeno"], true, "{v:#}");
    assert_eq!(v["dclSeen"]["uuid"], "polyfill-36", "{v:#}");
    assert_eq!(v["dclSeen"]["prWrapped"], true, "{v:#}");
    assert_eq!(v["dclSeen"]["noDeno"], true, "{v:#}");

    // 2. MobileIOS starting insecure (`http://`) -> `webidl::apply_secure_context(scope, true)`
    //    must restore BOTH `Device{Motion,Orientation}Event` AND their iOS 13+ `.requestPermission()`.
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("http://ios.example/").unwrap()),
            stealth_profile: Some(iphone_15_pro_safari_18()),
            is_secure_context: false,
            ..Default::default()
        },
    );
    let insec_raw = rt
        .execute_script(
            "JSON.stringify({ dm: typeof DeviceMotionEvent, dor: typeof DeviceOrientationEvent })",
            None,
        )
        .expect("check ios insecure");
    let insec: Value = serde_json::from_str(&insec_raw).expect("parse ios insec");
    assert_eq!(insec["dm"], "undefined", "{insec:#}");
    assert_eq!(insec["dor"], "undefined", "{insec:#}");

    {
        let inner = rt.inner();
        inner
            .op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = true;
        let ctx = inner.main_context();
        v8::scope_with_context!(scope, inner.v8_isolate(), &ctx);
        webidl::apply_secure_context(scope, true);
    }

    rt.execute_script(
        r#"(async () => {
            const m = await DeviceMotionEvent.requestPermission();
            const o = await DeviceOrientationEvent.requestPermission();
            globalThis.__iosSec = JSON.stringify({
                dmFn: typeof DeviceMotionEvent.requestPermission === 'function',
                dorFn: typeof DeviceOrientationEvent.requestPermission === 'function',
                m,
                o,
            });
        })()"#,
        None,
    )
    .expect("kick ios secure check");
    let _ = rt.inner().run_event_loop(Default::default()).await;
    let sec_raw = rt
        .execute_script("globalThis.__iosSec || 'null'", None)
        .expect("read __iosSec");
    let sec: Value = serde_json::from_str(&sec_raw).expect("parse ios sec");
    assert_eq!(sec["dmFn"], true, "{sec:#}");
    assert_eq!(sec["dorFn"], true, "{sec:#}");
    assert_eq!(sec["m"], "denied", "{sec:#}");
    assert_eq!(sec["o"], "denied", "{sec:#}");
}
