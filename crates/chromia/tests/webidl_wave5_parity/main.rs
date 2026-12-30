//! Native WebIDL Wave 5 parity, Window/Worker exposure, child-realm identity,
//! `structuredClone` / `atob` / `btoa` / `ImageBitmap`, native `console` &
//! timers, all 29 UI/DOM Event interfaces, V8 snapshot restore, cyclic GC
//! reclamation, and Chrome 148 differential parity.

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

pub(crate) const WAVE5_WORKER_INTERFACES_JS: &str = r#"[
    'ImageBitmap', 'ProgressEvent', 'CloseEvent', 'SecurityPolicyViolationEvent'
]"#;

pub(crate) const WAVE5_WINDOW_ONLY_INTERFACES_JS: &str = r#"[
    'UIEvent', 'MouseEvent', 'PointerEvent', 'WheelEvent', 'DragEvent',
    'KeyboardEvent', 'InputEvent', 'FocusEvent', 'CompositionEvent',
    'Touch', 'TouchList', 'TouchEvent',
    'AnimationEvent', 'TransitionEvent', 'ClipboardEvent',
    'HashChangeEvent', 'PopStateEvent', 'PageTransitionEvent',
    'SubmitEvent', 'FormDataEvent', 'ToggleEvent', 'BeforeUnloadEvent',
    'DeviceMotionEvent', 'DeviceMotionEventAcceleration',
    'DeviceMotionEventRotationRate', 'DeviceOrientationEvent',
    'IdleDeadline'
]"#;

pub(crate) const WAVE5_ALL_31_INTERFACES_JS: &str = r#"[
    'ImageBitmap', 'ProgressEvent', 'CloseEvent', 'SecurityPolicyViolationEvent',
    'UIEvent', 'MouseEvent', 'PointerEvent', 'WheelEvent', 'DragEvent',
    'KeyboardEvent', 'InputEvent', 'FocusEvent', 'CompositionEvent',
    'Touch', 'TouchList', 'TouchEvent',
    'AnimationEvent', 'TransitionEvent', 'ClipboardEvent',
    'HashChangeEvent', 'PopStateEvent', 'PageTransitionEvent',
    'SubmitEvent', 'FormDataEvent', 'ToggleEvent', 'BeforeUnloadEvent',
    'DeviceMotionEvent', 'DeviceMotionEventAcceleration',
    'DeviceMotionEventRotationRate', 'DeviceOrientationEvent',
    'IdleDeadline'
]"#;

pub(crate) const WAVE5_WORKER_GLOBALS_JS: &str = r#"[
    'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval',
    'queueMicrotask', 'structuredClone', 'atob', 'btoa', 'createImageBitmap',
    'requestAnimationFrame', 'cancelAnimationFrame'
]"#;

pub(crate) const WAVE5_WINDOW_ONLY_GLOBALS_JS: &str = r#"[
    'webkitRequestAnimationFrame', 'webkitCancelAnimationFrame',
    'requestIdleCallback', 'cancelIdleCallback'
]"#;

pub(crate) async fn eval_json(script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        "https://example.com/app",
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
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        "https://example.com/app",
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

pub(crate) fn new_clean_runtime(html: &str) -> BrowserJsRuntime {
    let dom = chromia::html_parser::parse_html(html);
    BrowserJsRuntime::new(dom)
}

#[tokio::test]
async fn wave5_all_31_constructors_and_globals_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE5_ALL_31_INTERFACES_JS};
        const fnNames = [...{WAVE5_WORKER_GLOBALS_JS}, ...{WAVE5_WINDOW_ONLY_GLOBALS_JS}];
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
        for (const fn of fnNames) {{
            const f = globalThis[fn];
            if (typeof f !== 'function') {{ problems.push(fn + ':not-function'); continue; }}
            const s = Function.prototype.toString.call(f);
            if (s !== `function ${{fn}}() {{ [native code] }}`) {{
                problems.push(fn + ':fn-toString:' + s);
            }}
            if (Object.prototype.hasOwnProperty.call(f, 'prototype')) {{
                problems.push(fn + ':has-prototype');
            }}
            let ctorThrew = false;
            try {{ new f(); }} catch (e) {{ ctorThrew = e instanceof TypeError; }}
            if (!ctorThrew) problems.push(fn + ':constructable');
        }}
        if (globalThis.clearTimeout === globalThis.clearInterval) {{
            problems.push('clearTimeout===clearInterval');
        }}
        if (globalThis.webkitRequestAnimationFrame === globalThis.requestAnimationFrame) {{
            problems.push('webkitRequestAnimationFrame===requestAnimationFrame');
        }}
        if (globalThis.webkitCancelAnimationFrame === globalThis.cancelAnimationFrame) {{
            problems.push('webkitCancelAnimationFrame===cancelAnimationFrame');
        }}
        // Native console surface
        if (Object.prototype.toString.call(console) !== '[object console]') {{
            problems.push('console:tag:' + Object.prototype.toString.call(console));
        }}
        for (const m of ['log','info','warn','error','debug','trace','dir','dirxml',
            'table','assert','count','countReset','group','groupCollapsed','groupEnd',
            'time','timeLog','timeEnd','clear']) {{
            const f = console[m];
            if (typeof f !== 'function') {{ problems.push('console.' + m + ':missing'); continue; }}
            const s = Function.prototype.toString.call(f);
            if (s !== `function ${{m}}() {{ [native code] }}`) {{
                problems.push('console.' + m + ':toString:' + s);
            }}
        }}
        // Zero transient Wave 5 hook leaks on globalThis
        for (const h of ['__bo_wire_serialize', '__bo_wire_deserialize',
            '__bo_bind_wire_serialize', '__bo_bind_wire_deserialize']) {{
            if (h in globalThis) problems.push('leaked-hook:' + h);
        }}
        return {{ count: names.length, fnCount: fnNames.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 31);
    assert_eq!(res["fnCount"], 15);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave5_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE5_ALL_31_INTERFACES_JS};
        const fnNames = [...{WAVE5_WORKER_GLOBALS_JS}, ...{WAVE5_WINDOW_ONLY_GLOBALS_JS}];
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                class K extends fn {{}}
                leaks.push(label + ':unexpected-extends-ok');
            }} catch (e) {{
                const msg = String(e && e.message || e);
                if (msg.includes('=>') || msg.includes('return ') || msg.includes('op_')) {{
                    leaks.push(label + ':source-leak:' + msg.slice(0, 80));
                }}
            }}
        }};
        for (const fn of fnNames) checkNonCtor(fn, globalThis[fn]);
        for (const n of names) {{
            const p = globalThis[n].prototype;
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') checkNonCtor(n + '.' + k, d.value);
                if (typeof d.get === 'function') checkNonCtor(n + '.get:' + k, d.get);
                if (typeof d.set === 'function') checkNonCtor(n + '.set:' + k, d.set);
            }}
        }}
        class MyUI extends UIEvent {{}}
        class MyMouse extends MouseEvent {{}}
        class MyKey extends KeyboardEvent {{}}
        class MyClose extends CloseEvent {{}}
        class MyProg extends ProgressEvent {{}}
        return {{
            leaks,
            subUI: new MyUI('u') instanceof UIEvent && new MyUI('u') instanceof Event,
            subMouse: new MyMouse('click') instanceof MouseEvent,
            subKey: new MyKey('keydown', {{ key: 'a' }}).key === 'a',
            subClose: new MyClose('close', {{ code: 1000 }}).code === 1000,
            subProg: new MyProg('progress', {{ loaded: 5 }}).loaded === 5,
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    assert_eq!(res["subUI"], true);
    assert_eq!(res["subMouse"], true);
    assert_eq!(res["subKey"], true);
    assert_eq!(res["subClose"], true);
    assert_eq!(res["subProg"], true);
}

#[tokio::test]
async fn wave5_prototype_chains_illegal_ctors_and_brand_checks() {
    let res = eval_json(
        r#"
        const expectedParents = {
            ImageBitmap: Object,
            ProgressEvent: Event,
            CloseEvent: Event,
            SecurityPolicyViolationEvent: Event,
            UIEvent: Event,
            MouseEvent: UIEvent,
            PointerEvent: MouseEvent,
            WheelEvent: MouseEvent,
            DragEvent: MouseEvent,
            KeyboardEvent: UIEvent,
            InputEvent: UIEvent,
            FocusEvent: UIEvent,
            CompositionEvent: UIEvent,
            Touch: Object,
            TouchList: Object,
            TouchEvent: UIEvent,
            AnimationEvent: Event,
            TransitionEvent: Event,
            ClipboardEvent: Event,
            HashChangeEvent: Event,
            PopStateEvent: Event,
            PageTransitionEvent: Event,
            SubmitEvent: Event,
            FormDataEvent: Event,
            ToggleEvent: Event,
            BeforeUnloadEvent: Event,
            DeviceMotionEvent: Event,
            DeviceMotionEventAcceleration: Object,
            DeviceMotionEventRotationRate: Object,
            DeviceOrientationEvent: Event,
            IdleDeadline: Object,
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
            'ImageBitmap', 'TouchList', 'IdleDeadline', 'BeforeUnloadEvent',
            'DeviceMotionEventAcceleration', 'DeviceMotionEventRotationRate',
        ];
        const illegalErrors = [];
        for (const n of illegalCtors) {
            try { new globalThis[n](); illegalErrors.push(n + ':did-not-throw'); }
            catch (e) { if (!(e instanceof TypeError)) illegalErrors.push(n + ':' + e.name); }
        }
        const brandErrors = [];
        const checkBrand = (label, fn) => {
            try { fn(); brandErrors.push(label + ':did-not-throw'); }
            catch (e) { if (!(e instanceof TypeError)) brandErrors.push(label + ':' + e.name); }
        };
        checkBrand('ImageBitmap.width', () => Object.getOwnPropertyDescriptor(ImageBitmap.prototype, 'width').get.call({}));
        checkBrand('ImageBitmap.close', () => ImageBitmap.prototype.close.call({}));
        checkBrand('UIEvent.detail', () => Object.getOwnPropertyDescriptor(UIEvent.prototype, 'detail').get.call({}));
        checkBrand('MouseEvent.clientX', () => Object.getOwnPropertyDescriptor(MouseEvent.prototype, 'clientX').get.call({}));
        checkBrand('MouseEvent.getModifierState', () => MouseEvent.prototype.getModifierState.call({}, 'Shift'));
        checkBrand('PointerEvent.pointerId', () => Object.getOwnPropertyDescriptor(PointerEvent.prototype, 'pointerId').get.call({}));
        checkBrand('WheelEvent.deltaY', () => Object.getOwnPropertyDescriptor(WheelEvent.prototype, 'deltaY').get.call({}));
        checkBrand('KeyboardEvent.key', () => Object.getOwnPropertyDescriptor(KeyboardEvent.prototype, 'key').get.call({}));
        checkBrand('FocusEvent.relatedTarget', () => Object.getOwnPropertyDescriptor(FocusEvent.prototype, 'relatedTarget').get.call({}));
        checkBrand('CloseEvent.code', () => Object.getOwnPropertyDescriptor(CloseEvent.prototype, 'code').get.call({}));
        checkBrand('ProgressEvent.loaded', () => Object.getOwnPropertyDescriptor(ProgressEvent.prototype, 'loaded').get.call({}));
        checkBrand('ToggleEvent.newState', () => Object.getOwnPropertyDescriptor(ToggleEvent.prototype, 'newState').get.call({}));
        checkBrand('IdleDeadline.didTimeout', () => Object.getOwnPropertyDescriptor(IdleDeadline.prototype, 'didTimeout').get.call({}));
        return { chainErrors, illegalErrors, brandErrors };
        "#,
    )
    .await;
    assert_eq!(res["chainErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["illegalErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["brandErrors"], serde_json::json!([]), "res: {res:#}");
}

#[tokio::test]
async fn wave5_child_realms_expose_all_31_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave5(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_31: &[&str] = &[
        "ImageBitmap",
        "ProgressEvent",
        "CloseEvent",
        "SecurityPolicyViolationEvent",
        "UIEvent",
        "MouseEvent",
        "PointerEvent",
        "WheelEvent",
        "DragEvent",
        "KeyboardEvent",
        "InputEvent",
        "FocusEvent",
        "CompositionEvent",
        "Touch",
        "TouchList",
        "TouchEvent",
        "AnimationEvent",
        "TransitionEvent",
        "ClipboardEvent",
        "HashChangeEvent",
        "PopStateEvent",
        "PageTransitionEvent",
        "SubmitEvent",
        "FormDataEvent",
        "ToggleEvent",
        "BeforeUnloadEvent",
        "DeviceMotionEvent",
        "DeviceMotionEventAcceleration",
        "DeviceMotionEventRotationRate",
        "DeviceOrientationEvent",
        "IdleDeadline",
    ];
    for &name in ALL_31 {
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
            const ev = new PointerEvent('pointerdown', { clientX: 12, pointerType: 'mouse' });
            const cloned = structuredClone({ a: [1, 2], s: new Set(['x']) });
            return (ev instanceof PointerEvent)
                && (ev instanceof MouseEvent)
                && (ev instanceof UIEvent)
                && (ev instanceof Event)
                && ev.clientX === 12
                && btoa(atob('SGVsbG8=')) === 'SGVsbG8='
                && cloned.s.has('x')
                && typeof console.log === 'function'
                && typeof setTimeout === 'function';
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 5 operations failed"
    );
}

#[tokio::test]
async fn wave5_worker_exposes_only_worker_surface_and_excludes_window_only() {
    let script = format!(
        r#"
        const workerSrc = `
            (async () => {{
                const expectedIfaces = {WAVE5_WORKER_INTERFACES_JS};
                const excludedIfaces = {WAVE5_WINDOW_ONLY_INTERFACES_JS};
                const expectedFns = {WAVE5_WORKER_GLOBALS_JS};
                const excludedFns = {WAVE5_WINDOW_ONLY_GLOBALS_JS};

                const missingIfaces = expectedIfaces.filter(n => typeof self[n] !== 'function');
                const nonNativeIfaces = expectedIfaces.filter(n =>
                    typeof self[n] === 'function'
                    && Function.prototype.toString.call(self[n]) !== 'function ' + n + '() {{ [native code] }}'
                );
                const leakedIfaces = excludedIfaces.filter(n => n in self);
                const missingFns = expectedFns.filter(n => typeof self[n] !== 'function');
                const leakedFns = excludedFns.filter(n => n in self);

                const obj = {{ label: 'w5' }};
                obj.self = obj;
                const cloned = structuredClone(obj);
                const pe = new ProgressEvent('progress', {{ loaded: 7, total: 10 }});
                const ce = new CloseEvent('close', {{ code: 1000, wasClean: true }});
                const sp = new SecurityPolicyViolationEvent('securitypolicyviolation', {{ blockedURI: 'https://x.test' }});

                postMessage(JSON.stringify({{
                    missingIfaces,
                    nonNativeIfaces,
                    leakedIfaces,
                    missingFns,
                    leakedFns,
                    cloneOk: cloned.self === cloned && cloned.label === 'w5',
                    base64Ok: atob(btoa('worker-wave5')) === 'worker-wave5',
                    eventsOk: pe.loaded === 7 && ce.code === 1000 && sp.blockedURI === 'https://x.test',
                    consoleOk: typeof console.log === 'function' && Object.prototype.toString.call(console) === '[object console]',
                    noHookLeak: !('__bo_wire_serialize' in self)
                        && !('__bo_wire_deserialize' in self)
                        && !('__bo_bind_wire_serialize' in self)
                        && !('__bo_bind_wire_deserialize' in self),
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
        res["leakedIfaces"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(res["missingFns"], serde_json::json!([]), "worker: {res:#}");
    assert_eq!(res["leakedFns"], serde_json::json!([]), "worker: {res:#}");
    assert_eq!(res["cloneOk"], true, "worker: {res:#}");
    assert_eq!(res["base64Ok"], true, "worker: {res:#}");
    assert_eq!(res["eventsOk"], true, "worker: {res:#}");
    assert_eq!(res["consoleOk"], true, "worker: {res:#}");
    assert_eq!(res["noHookLeak"], true, "worker: {res:#}");
}
