//! Native WebIDL Wave 1 surface audit and Chrome 148 differential parity suite.
//!
//! Covers all 20 Wave 1 native V8 interfaces (`DOMException`, `Event`,
//! `CustomEvent`, `ErrorEvent`, `MessageEvent`, `PromiseRejectionEvent`,
//! `EventTarget`, `AbortController`, `AbortSignal`, `URL`, `URLSearchParams`,
//! `TextEncoder`, `TextDecoder`, `Headers`, `FormData`, `Request`, `Response`,
//! `Blob`, `File`, `FileReader`):
//! - Genuine `[native code]` stringification on constructors, methods, accessors,
//!   and static methods.
//! - Zero JS source leaks via `class K extends <fn> {}` TypeError messages.
//! - `Symbol.toStringTag`, non-enumerable globals, prototype chains, child
//!   iframe realm identity, and `Illegal invocation` receiver brand checks.
//! - Deep offline W3C File API (`Blob`, `File`, `FileReader`) regression checks.
//! - `#[ignore]` local Google Chrome 148 differential parity test comparing
//!   BrowserOxide and `/usr/bin/google-chrome` on the exact same probe page.

mod chrome_diff;
mod file_api_tests;

use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl;
use browser_oxide::stealth::presets::chrome_148_windows;
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE1_INTERFACES_JS: &str = r#"[
    'DOMException', 'Event', 'CustomEvent', 'ErrorEvent', 'MessageEvent',
    'PromiseRejectionEvent', 'EventTarget', 'AbortController', 'AbortSignal',
    'URL', 'URLSearchParams', 'TextEncoder', 'TextDecoder', 'Headers',
    'FormData', 'Request', 'Response', 'Blob', 'File', 'FileReader'
]"#;

pub(crate) async fn eval_json(script: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/",
        chrome_148_windows(),
    )
    .await
    .expect("build page");
    let raw = page
        .evaluate(&format!("JSON.stringify((() => {{ {script} }})())"))
        .expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/",
        chrome_148_windows(),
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
    page.evaluate_async("void 0", Duration::from_millis(120))
        .await
        .ok();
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
// Offline Wave 1 Native Surface Audit (all 20 interfaces)
// ============================================================================

#[tokio::test]
async fn wave1_all_20_constructors_and_methods_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE1_INTERFACES_JS};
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
                        problems.push(`${{n}}.prototype.${{k}}:method-str:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (!gs.includes('[native code]')) {{
                        problems.push(`${{n}}.prototype.${{k}}:getter-str:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (!ss.includes('[native code]')) {{
                        problems.push(`${{n}}.prototype.${{k}}:setter-str:${{ss}}`);
                    }}
                }}
            }}
            for (const sk of Object.getOwnPropertyNames(C)) {{
                if (sk === 'length' || sk === 'name' || sk === 'prototype') continue;
                const sd = Object.getOwnPropertyDescriptor(C, sk);
                if (typeof sd.value === 'function') {{
                    const ss = Function.prototype.toString.call(sd.value);
                    if (ss !== `function ${{sk}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.${{sk}}:static-str:${{ss}}`);
                    }}
                }}
            }}
        }}
        return {{ count: names.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 20);
    assert_eq!(
        res["problems"],
        serde_json::json!([]),
        "native surface audit failed: {res:#}"
    );
}

#[tokio::test]
async fn wave1_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE1_INTERFACES_JS};
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                globalThis.__extTarget = fn;
                eval('class __Sub extends globalThis.__extTarget {{}}');
                leaks.push(label + ':unexpectedly-constructable');
            }} catch (e) {{
                const msg = String(e && e.message || '');
                if (!msg.includes('[native code]') || msg.includes('=>')
                    || msg.includes('_browser_oxide') || msg.includes('WeakMap')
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
        class MyBlob extends Blob {{}}
        class MyTarget extends EventTarget {{}}
        class MyEvent extends Event {{}}
        class MyHeaders extends Headers {{}}
        class MyParams extends URLSearchParams {{}}
        return {{
            leaks,
            subBlob: new MyBlob(['ok']).size === 2,
            subTarget: new MyTarget() instanceof EventTarget,
            subEvent: new MyEvent('ping').type === 'ping',
            subEventToStringIsUserCode: Function.prototype.toString.call(MyEvent).includes('class MyEvent'),
            subHeaders: (() => {{ const h = new MyHeaders(); h.append('x-a', '1'); return h.get('x-a') === '1'; }})(),
            subParams: new MyParams('a=1').get('a') === '1',
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    assert_eq!(res["subBlob"], true);
    assert_eq!(res["subTarget"], true);
    assert_eq!(res["subEvent"], true);
    assert_eq!(res["subEventToStringIsUserCode"], true);
    assert_eq!(res["subHeaders"], true);
    assert_eq!(res["subParams"], true);
}

#[tokio::test]
async fn wave1_prototype_chains_and_brand_checks() {
    let script = r#"
        const chains = {
            domEx: Object.getPrototypeOf(DOMException.prototype) === Error.prototype,
            customEv: Object.getPrototypeOf(CustomEvent.prototype) === Event.prototype
                && Object.getPrototypeOf(CustomEvent) === Event,
            errEv: Object.getPrototypeOf(ErrorEvent.prototype) === Event.prototype
                && Object.getPrototypeOf(ErrorEvent) === Event,
            msgEv: Object.getPrototypeOf(MessageEvent.prototype) === Event.prototype
                && Object.getPrototypeOf(MessageEvent) === Event,
            rejEv: Object.getPrototypeOf(PromiseRejectionEvent.prototype) === Event.prototype
                && Object.getPrototypeOf(PromiseRejectionEvent) === Event,
            abortSig: Object.getPrototypeOf(AbortSignal.prototype) === EventTarget.prototype
                && Object.getPrototypeOf(AbortSignal) === EventTarget,
            file: Object.getPrototypeOf(File.prototype) === Blob.prototype
                && Object.getPrototypeOf(File) === Blob,
            fileReader: Object.getPrototypeOf(FileReader.prototype) === EventTarget.prototype
                && Object.getPrototypeOf(FileReader) === EventTarget,
        };
        const mustThrowTypeError = (fn) => {
            try { fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const brands = {
            domEx: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(DOMException.prototype, 'name').get.call({})),
            event: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(Event.prototype, 'type').get.call({})),
            customEvOnEvent: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(CustomEvent.prototype, 'detail').get.call(new Event('x'))),
            eventTarget: mustThrowTypeError(() => EventTarget.prototype.addEventListener.call({}, 'x', () => {})),
            abortCtrl: mustThrowTypeError(() => AbortController.prototype.abort.call({})),
            abortSig: mustThrowTypeError(() => AbortSignal.prototype.throwIfAborted.call({})),
            url: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(URL.prototype, 'href').get.call({})),
            usp: mustThrowTypeError(() => URLSearchParams.prototype.get.call({}, 'a')),
            te: mustThrowTypeError(() => TextEncoder.prototype.encode.call({}, 'a')),
            td: mustThrowTypeError(() => TextDecoder.prototype.decode.call({})),
            headers: mustThrowTypeError(() => Headers.prototype.append.call({}, 'a', 'b')),
            formData: mustThrowTypeError(() => FormData.prototype.append.call({}, 'a', 'b')),
            request: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(Request.prototype, 'url').get.call({})),
            response: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(Response.prototype, 'status').get.call({})),
            blob: mustThrowTypeError(() => Blob.prototype.slice.call({})),
            fileOnBlob: mustThrowTypeError(() => Object.getOwnPropertyDescriptor(File.prototype, 'name').get.call(new Blob())),
            fileReader: mustThrowTypeError(() => FileReader.prototype.abort.call({})),
        };
        return { chains, brands };
    "#;
    let res = eval_json(script).await;
    for (k, v) in res["chains"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "prototype chain mismatch for {k}");
    }
    for (k, v) in res["brands"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "brand check did not throw for {k}");
    }
}

#[test]
fn wave1_child_realms_expose_all_20_distinct_native_constructors() {
    let _tokio_guard = browser_oxide::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_20: &[&str] = &[
        "DOMException",
        "Event",
        "CustomEvent",
        "ErrorEvent",
        "MessageEvent",
        "PromiseRejectionEvent",
        "EventTarget",
        "AbortController",
        "AbortSignal",
        "URL",
        "URLSearchParams",
        "TextEncoder",
        "TextDecoder",
        "Headers",
        "FormData",
        "Request",
        "Response",
        "Blob",
        "File",
        "FileReader",
    ];
    for &name in ALL_20 {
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
            const b = new Blob(['child'], { type: 'TEXT/PLAIN' });
            const f = new File(['x'], 'a.txt');
            const fr = new FileReader();
            const h = new Headers();
            h.append('x-a', '1');
            const u = new URL('https://example.com/?a=1');
            return b.size === 5 && b.type === 'text/plain'
                && (f instanceof Blob) && (fr instanceof EventTarget)
                && h.get('x-a') === '1' && u.searchParams.get('a') === '1'
                && Function.prototype.toString.call(Blob) === 'function Blob() { [native code] }'
                && Function.prototype.toString.call(FileReader) === 'function FileReader() { [native code] }';
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 1 native operations failed"
    );
}
