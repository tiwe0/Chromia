//! Interfaces that are made when a page first reads them: V8's lazy data
//! properties, parity with interfaces made at once, overwritten and deleted
//! siblings, objects made by Rust, child iframe realms, workers,
//! `[SecureContext]` / MobileIOS gating, `reset_for_reuse`, and multi-nav LIFO
//! drop safety.

use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::extensions::stealth_ext::StealthState;
use chromia::js_runtime::runtime::{BrowserRuntimeOptions, create_worker_runtime};
use chromia::stealth::chrome_160_macos;
use chromia::stealth::presets::iphone_15_pro_safari_18;
use deno_core::{JsRuntime, v8};
use std::sync::atomic::{AtomicUsize, Ordering};

fn eval_rt(rt: &mut BrowserJsRuntime, code: &str) -> String {
    rt.execute_script(code, None)
        .unwrap_or_else(|e| panic!("JS error in `{code}`: {e}"))
}

fn make_window_rt(is_secure: bool) -> BrowserJsRuntime {
    let client = chromia::net::HttpClient::new(&chrome_160_macos()).unwrap();
    let dom =
        chromia::html_parser::parse_html("<!doctype html><html><head></head><body></body></html>");
    BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_macos()),
            http_client: Some(client),
            is_secure_context: is_secure,
            enable_humanize: false,
            ..Default::default()
        },
    )
}

static LAZY_CALLS: AtomicUsize = AtomicUsize::new(0);

fn test_lazy_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    LAZY_CALLS.fetch_add(1, Ordering::SeqCst);
    let tag = args.data().int32_value(scope).unwrap_or(-1);
    let tmpl = v8::FunctionTemplate::builder(
        |_s: &mut v8::PinScope, _a: v8::FunctionCallbackArguments, mut r: v8::ReturnValue| {
            r.set_int32(42);
        },
    )
    .length(1)
    .build(scope);
    let name_str = v8::String::new(scope, &format!("LazyFn{tag}")).unwrap();
    tmpl.set_class_name(name_str);
    let func = tmpl.get_function(scope).unwrap();
    func.set_name(name_str);
    rv.set(func.into());
}

#[test]
fn v8_lazy_data_property_spec_proof() {
    LAZY_CALLS.store(0, Ordering::SeqCst);
    let mut page = make_window_rt(true);
    let runtime = page.inner();
    {
        let __ctx = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), __ctx);
        let global = scope.get_current_context().global(scope);
        for (idx, name) in [
            "LazyRead",
            "LazyDesc",
            "LazyOverwrite",
            "LazyDelete",
            "LazyDefine",
        ]
        .iter()
        .enumerate()
        {
            let k = v8::String::new(scope, name).unwrap();
            let d = v8::Integer::new(scope, idx as i32);
            let ok = global.set_lazy_data_property_with_data(
                scope,
                k.into(),
                test_lazy_getter,
                d.into(),
                v8::PropertyAttribute::DONT_ENUM,
                v8::SideEffectType::HasNoSideEffect,
                v8::SideEffectType::HasSideEffect,
            );
            assert_eq!(ok, Some(true));
        }
        let prop_args = v8::GetPropertyNamesArgs {
            mode: v8::KeyCollectionMode::OwnOnly,
            property_filter: v8::PropertyFilter::ALL_PROPERTIES,
            index_filter: v8::IndexFilter::IncludeIndices,
            key_conversion: v8::KeyConversionMode::ConvertToString,
        };
        let _ = global.get_own_property_names(scope, prop_args).unwrap();
        assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), 0);
    }

    let eval_str = |rt: &mut JsRuntime, code: &str| -> String {
        let val = rt.execute_script("<test>", code.to_string()).unwrap();
        let __ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), __ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };

    let meta = eval_str(
        runtime,
        r#"JSON.stringify({
            inRead: 'LazyRead' in globalThis,
            hasRead: Object.prototype.hasOwnProperty.call(globalThis, 'LazyRead'),
            inNames: Object.getOwnPropertyNames(globalThis).includes('LazyRead'),
            inKeys: Object.keys(globalThis).includes('LazyRead')
        })"#,
    );
    assert_eq!(
        meta,
        r#"{"inRead":true,"hasRead":true,"inNames":true,"inKeys":false}"#
    );
    assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), 0);

    assert_eq!(
        eval_str(
            runtime,
            "typeof LazyRead + ':' + LazyRead.name + ':' + (LazyRead === globalThis.LazyRead)"
        ),
        "function:LazyFn0:true"
    );
    assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), 1);

    assert_eq!(
        eval_str(
            runtime,
            r#"(() => {
                const d = Object.getOwnPropertyDescriptor(globalThis, 'LazyDesc');
                return JSON.stringify({
                    t: typeof d.value, get: 'get' in d, set: 'set' in d,
                    w: d.writable, e: d.enumerable, c: d.configurable
                });
            })()"#
        ),
        r#"{"t":"function","get":false,"set":false,"w":true,"e":false,"c":true}"#
    );
    assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), 2);

    let before_ow = LAZY_CALLS.load(Ordering::SeqCst);
    assert_eq!(
        eval_str(
            runtime,
            "globalThis.LazyOverwrite = 123; globalThis.LazyOverwrite"
        ),
        "123"
    );
    assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), before_ow);

    let before_del = LAZY_CALLS.load(Ordering::SeqCst);
    assert_eq!(
        eval_str(
            runtime,
            "String(delete globalThis.LazyDelete) + ':' + ('LazyDelete' in globalThis)"
        ),
        "true:false"
    );
    assert_eq!(LAZY_CALLS.load(Ordering::SeqCst), before_del);

    assert_eq!(
        eval_str(
            runtime,
            "Object.defineProperty(globalThis, 'LazyDefine', { value: 99, configurable: true }); globalThis.LazyDefine"
        ),
        "99"
    );
}

#[test]
fn lazy_webidl_descriptor_and_behavior_parity() {
    let mut rt = make_window_rt(true);

    // 1. Metadata & genuine data descriptor parity across many interfaces.
    let res = eval_rt(
        &mut rt,
        r#"(() => {
            const ctors = [
                'DOMRect', 'WebKitCSSMatrix',
                'AudioContext', 'BaseAudioContext',
                'SpeechSynthesis', 'SpeechSynthesisUtterance',
                'ReadableStream', 'CompressionStream',
                'MouseEvent', 'PointerEvent', 'DeviceMotionEvent',
                'XMLHttpRequest', 'WebSocket', 'BroadcastChannel',
                'IDBFactory', 'IDBOpenDBRequest',
                'Cache', 'CacheStorage', 'CookieStore',
                'CanvasRenderingContext2D', 'OffscreenCanvas', 'ImageData',
                'WebGLRenderingContext', 'WebGL2RenderingContext',
                'FontFace', 'MediaSource', 'RTCPeerConnection', 'MediaDevices',
                'GPU', 'GPUDevice',
                'HTMLFormElement', 'HTMLInputElement', 'ValidityState', 'Option',
                'MathMLElement', 'DOMParser', 'XMLSerializer',
                'SVGPathElement', 'SVGSVGElement', 'SVGAnimatedString',
                'NavigatorUAData', 'Permissions', 'Clipboard', 'Bluetooth', 'USB', 'PublicKeyCredential',
                'Scheduler', 'Notification', 'PaymentRequest', 'TrustedTypePolicyFactory',
                'Sensor', 'AbsoluteOrientationSensor', 'NodeFilter',
                'webkitRTCPeerConnection', 'webkitSpeechRecognition'
            ];
            const ownNames = new Set(Object.getOwnPropertyNames(window));
            const enumKeys = new Set(Object.keys(window));
            const errs = [];
            for (const name of ctors) {
                if (!(name in window)) errs.push('missing in: ' + name);
                if (!Object.prototype.hasOwnProperty.call(window, name)) errs.push('missing hasOwn: ' + name);
                if (!ownNames.has(name)) errs.push('missing getOwnPropertyNames: ' + name);
                if (enumKeys.has(name)) errs.push('unexpected enumerable: ' + name);
                const d = Object.getOwnPropertyDescriptor(window, name);
                if (!d || typeof d.value !== 'function' || 'get' in d || 'set' in d
                    || d.writable !== true || d.enumerable !== false || d.configurable !== true) {
                    errs.push('bad desc: ' + name + ' ' + JSON.stringify(d));
                }
                const s = Function.prototype.toString.call(d.value);
                if (!s.includes('[native code]')) errs.push('non-native toString: ' + name + '=' + s);
            }
            for (const ns of ['GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite']) {
                const d = Object.getOwnPropertyDescriptor(window, ns);
                if (!d || typeof d.value !== 'object' || 'get' in d || d.writable !== true || d.enumerable !== false || d.configurable !== true) {
                    errs.push('bad ns desc: ' + ns);
                }
            }
            return errs.length === 0 ? 'OK' : errs.join('; ');
        })()"#,
    );
    assert_eq!(res, "OK");

    // 2. Constructor prototype chains (subclass accessed BEFORE superclass!), instanceof, and subclassing.
    let mut rt2 = make_window_rt(true);
    let chains = eval_rt(
        &mut rt2,
        r#"(() => {
            const checks = [
                Object.getPrototypeOf(SVGPathElement) === SVGGeometryElement,
                Object.getPrototypeOf(SVGGeometryElement) === SVGGraphicsElement,
                Object.getPrototypeOf(SVGGraphicsElement) === SVGElement,
                Object.getPrototypeOf(PointerEvent) === MouseEvent,
                Object.getPrototypeOf(MouseEvent) === UIEvent,
                Object.getPrototypeOf(UIEvent) === Event,
                Object.getPrototypeOf(AudioContext) === BaseAudioContext,
                Object.getPrototypeOf(IDBOpenDBRequest) === IDBRequest,
                Object.getPrototypeOf(IDBRequest) === EventTarget,
                Object.getPrototypeOf(AbsoluteOrientationSensor) === OrientationSensor,
                Object.getPrototypeOf(OrientationSensor) === Sensor,
                Object.getPrototypeOf(Sensor) === EventTarget,
                WebKitCSSMatrix === DOMMatrix,
                webkitRTCPeerConnection === RTCPeerConnection,
                Option.prototype === HTMLOptionElement.prototype,
                WebGL2RenderingContext.TIMEOUT_IGNORED === -1,
                typeof StorageBucketManager.prototype.open === 'function',
                NodeFilter.SHOW_ELEMENT === 1,
                new DOMRect(1, 2, 3, 4) instanceof DOMRect,
                new DOMRect(1, 2, 3, 4) instanceof DOMRectReadOnly,
                new AudioContext() instanceof BaseAudioContext,
                new MouseEvent('click') instanceof UIEvent,
                new ReadableStream() instanceof ReadableStream,
                new DOMParser() instanceof DOMParser,
                new Option('lbl', 'val') instanceof HTMLOptionElement,
                new XMLHttpRequest() instanceof XMLHttpRequestEventTarget,
                new OffscreenCanvas(8, 8) instanceof OffscreenCanvas,
                (() => { class SubRect extends DOMRect {} return new SubRect(0,0,5,6) instanceof DOMRect; })(),
            ];
            const bad = checks.map((v, i) => v ? null : i).filter(x => x !== null);
            return bad.length === 0 ? 'OK' : 'failed indices: ' + bad.join(',');
        })()"#,
    );
    assert_eq!(chains, "OK");
}

#[test]
fn lazy_overwrite_delete_and_sibling_isolation() {
    let mut rt = make_window_rt(true);
    let res = eval_rt(
        &mut rt,
        r#"(() => {
            // Mutate/delete siblings BEFORE triggering group materialization!
            window.AudioContext = 42;
            delete window.OfflineAudioContext;
            window.WebGL2RenderingContext = 'custom-gl2';
            delete window.WebGLBuffer;
            window.SVGPathElement = 'custom-svg';
            delete window.SVGCircleElement;
            window.Sensor = 99;
            delete window.Accelerometer;

            // Trigger materialization via sibling reads & Rust DOM wrapping.
            const baseAudio = window.BaseAudioContext;
            const gl1 = window.WebGLRenderingContext;
            const rectEl = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
            const orient = window.OrientationSensor;

            const ok = [
                typeof baseAudio === 'function',
                window.AudioContext === 42,
                !('OfflineAudioContext' in window),
                typeof gl1 === 'function',
                window.WebGL2RenderingContext === 'custom-gl2',
                !('WebGLBuffer' in window),
                rectEl instanceof SVGRectElement,
                window.SVGPathElement === 'custom-svg',
                !('SVGCircleElement' in window),
                typeof orient === 'function',
                window.Sensor === 99,
                !('Accelerometer' in window),
                typeof Object.getPrototypeOf(orient) === 'function',
            ];
            const bad = ok.map((v, i) => v ? null : i).filter(x => x !== null);
            return bad.length === 0 ? 'OK' : 'failed: ' + bad.join(',');
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn lazy_rust_entrypoint_auto_materialization() {
    let mut rt = make_window_rt(true);
    // Access Rust-created instances FIRST, BEFORE ever reading any lazy constructor on window!
    let res = eval_rt(
        &mut rt,
        r#"(() => {
            const c2d = document.createElement('canvas');
            const ctx2d = c2d.getContext('2d');
            const cgl1 = document.createElement('canvas');
            const gl1 = cgl1.getContext('webgl');
            const cgl2 = document.createElement('canvas');
            const gl2 = cgl2.getContext('webgl2');
            const svgPath = document.createElementNS('http://www.w3.org/2000/svg', 'path');
            const svgCls = svgPath.className;
            const form = document.createElement('form');
            const sel = document.createElement('select');
            const inp = document.createElement('input');
            const valState = inp.validity;
            const mathEl = document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math');
            const fonts = document.fonts;
            const idb = window.indexedDB;
            const cacheStore = window.caches;
            const speech = window.speechSynthesis;
            const gpu = navigator.gpu;
            const mediaDev = navigator.mediaDevices;
            const perms = navigator.permissions;
            const tt = window.trustedTypes;
            const sched = window.scheduler;
            const rect = document.body.getBoundingClientRect();

            // What Rust has made is an event target exactly if its interface is one.
            const listen = EventTarget.prototype.addEventListener;
            listen.call(mediaDev, 'devicechange', () => {});
            let isRefused = false;
            try { listen.call(perms, 'change', () => {}); } catch { isRefused = true; }

            const checks = [
                isRefused,
                ctx2d instanceof CanvasRenderingContext2D,
                gl1 instanceof WebGLRenderingContext,
                gl2 instanceof WebGL2RenderingContext,
                gl2.TIMEOUT_IGNORED === -1,
                svgPath instanceof SVGPathElement,
                svgCls instanceof SVGAnimatedString,
                form instanceof HTMLFormElement,
                typeof form[Symbol.iterator] === 'function',
                sel instanceof HTMLSelectElement,
                typeof sel[Symbol.iterator] === 'function',
                valState instanceof ValidityState,
                mathEl instanceof MathMLElement,
                typeof fonts[Symbol.iterator] === 'function',
                idb instanceof IDBFactory,
                cacheStore instanceof CacheStorage,
                speech instanceof SpeechSynthesis,
                gpu instanceof GPU,
                mediaDev instanceof MediaDevices,
                perms instanceof Permissions,
                tt instanceof TrustedTypePolicyFactory,
                sched instanceof Scheduler,
                rect instanceof DOMRect,
            ];
            const bad = checks.map((v, i) => v ? null : i).filter(x => x !== null);
            return bad.length === 0 ? 'OK' : 'failed: ' + bad.join(',');
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[tokio::test]
async fn lazy_child_iframe_realm_parity() {
    let mut rt = make_window_rt(true);
    let res = eval_rt(
        &mut rt,
        r#"(() => {
            // Iframe A created BEFORE parent touches WebGL/SVG/Forms/Audio/Stubs.
            const f1 = document.createElement('iframe');
            document.body.appendChild(f1);
            const w1 = f1.contentWindow;

            // Materialize in parent AFTER f1 exists.
            const pGl2 = window.WebGL2RenderingContext;
            const pSvg = window.SVGPathElement;
            const pSensor = window.Sensor;

            // Iframe B created AFTER parent already materialized those groups.
            const f2 = document.createElement('iframe');
            document.body.appendChild(f2);
            const w2 = f2.contentWindow;

            const checks = [
                typeof w1.WebGL2RenderingContext === 'function',
                w1.WebGL2RenderingContext !== pGl2,
                w1.WebGL2RenderingContext.TIMEOUT_IGNORED === -1,
                typeof w1.SVGPathElement === 'function',
                w1.SVGPathElement !== pSvg,
                typeof w1.Sensor === 'function',
                w1.Sensor !== pSensor,
                w1.Option.prototype === w1.HTMLOptionElement.prototype,
                w1.WebKitCSSMatrix === w1.DOMMatrix,
                typeof w1.AudioContext === 'function',
                w1.AudioContext !== window.AudioContext,
                typeof w2.WebGL2RenderingContext === 'function',
                w2.WebGL2RenderingContext !== pGl2,
                w2.WebGL2RenderingContext.TIMEOUT_IGNORED === -1,
                typeof w2.SVGPathElement === 'function',
                w2.SVGPathElement !== pSvg,
                typeof w2.Sensor === 'function',
                w2.Sensor !== pSensor,
            ];
            const bad = checks.map((v, i) => v ? null : i).filter(x => x !== null);
            return bad.length === 0 ? 'OK' : 'failed: ' + bad.join(',');
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn lazy_worker_realm_isolation() {
    let mut worker = create_worker_runtime(Some(chrome_160_macos()), true);
    let val = worker
        .execute_script(
            "<worker-test>",
            r#"(() => {
                const mustExist = [
                    'DOMRect', 'ReadableStream', 'ProgressEvent', 'XMLHttpRequest',
                    'IDBFactory', 'Cache', 'CacheStorage', 'OffscreenCanvas',
                    'WebGLRenderingContext', 'WebGL2RenderingContext',
                    'FontFace', 'MediaSource', 'RTCDataChannel',
                    'GPU', 'GPUBufferUsage', 'Permissions', 'Scheduler', 'AudioDecoder'
                ];
                const mustBeAbsent = [
                    'AudioContext', 'SpeechSynthesis', 'CanvasRenderingContext2D',
                    'HTMLFormElement', 'SVGPathElement', 'MathMLElement', 'MouseEvent',
                    'RTCPeerConnection', 'CookieStore', 'WebKitCSSMatrix', 'Option',
                    'Sensor', 'NodeFilter', 'PaymentRequest', 'Bluetooth'
                ];
                const errs = [];
                for (const k of mustExist) {
                    if (!(k in globalThis)) errs.push('missing worker global: ' + k);
                    const t = typeof globalThis[k];
                    if (t !== 'function' && t !== 'object') errs.push('bad worker type: ' + k);
                }
                for (const k of mustBeAbsent) {
                    if (k in globalThis) errs.push('leaked window global into worker: ' + k);
                }
                return errs.length === 0 ? 'OK' : errs.join('; ');
            })()"#
                .to_string(),
        )
        .unwrap();
    let out = {
        let __ctx = worker.main_context();
        v8::scope_with_context!(scope, worker.v8_isolate(), __ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    assert_eq!(out, "OK");
}

#[test]
fn lazy_secure_context_ios_and_warm_reuse() {
    // 1. Insecure HTTP -> Secure HTTPS -> Insecure HTTP warm-reuse gating.
    let mut rt = make_window_rt(false);
    let http_check = eval_rt(
        &mut rt,
        r#"(() => {
            const scOnly = [
                'GPU', 'GPUBufferUsage', 'Cache', 'CacheStorage', 'CookieStore',
                'MediaDevices', 'MediaDeviceInfo', 'DeviceMotionEvent',
                'PressureObserver', 'PaymentRequest', 'Clipboard', 'Sensor'
            ];
            const leaked = scOnly.filter(k => k in window);
            return leaked.length === 0 ? 'OK' : 'leaked on HTTP: ' + leaked.join(',');
        })()"#,
    );
    assert_eq!(http_check, "OK");

    rt.op_state()
        .borrow_mut()
        .borrow_mut::<StealthState>()
        .is_secure_context = true;
    rt.reset_webidl_for_reuse();
    let https_check = eval_rt(
        &mut rt,
        r#"(() => {
            const scOnly = [
                'GPU', 'GPUBufferUsage', 'Cache', 'CacheStorage', 'CookieStore',
                'MediaDevices', 'MediaDeviceInfo', 'DeviceMotionEvent',
                'PressureObserver', 'PaymentRequest', 'Clipboard', 'Sensor'
            ];
            const missing = scOnly.filter(k => !(k in window) || (typeof window[k] !== 'function' && typeof window[k] !== 'object'));
            return missing.length === 0 ? 'OK' : 'missing on HTTPS: ' + missing.join(',');
        })()"#,
    );
    assert_eq!(https_check, "OK");

    rt.op_state()
        .borrow_mut()
        .borrow_mut::<StealthState>()
        .is_secure_context = false;
    rt.reset_webidl_for_reuse();
    let back_http = eval_rt(
        &mut rt,
        "['GPU','GPUBufferUsage','Cache','MediaDevices','DeviceMotionEvent','Sensor'].every(k => !(k in window)) ? 'OK' : 'FAIL'",
    );
    assert_eq!(back_http, "OK");
    drop(rt);

    // 2. MobileIOS Safari pruning + iOS DeviceMotionEvent.requestPermission + PaymentRequest pruning.
    let ios_profile = iphone_15_pro_safari_18();
    let ios_client = chromia::net::HttpClient::new(&ios_profile).unwrap();
    let mut ios_rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            stealth_profile: Some(ios_profile),
            http_client: Some(ios_client),
            is_secure_context: true,
            enable_humanize: false,
            ..Default::default()
        },
    );
    let ios_check = eval_rt(
        &mut ios_rt,
        r#"(() => {
            const hidden = [
                'GPU', 'GPUBufferUsage', 'Bluetooth', 'USB', 'HID', 'Serial',
                'BatteryManager', 'EyeDropper', 'IdleDetector', 'Sensor',
                'webkitSpeechRecognition'
            ];
            const leaked = hidden.filter(k => k in window);
            if (leaked.length) return 'iOS leaked: ' + leaked.join(',');
            if (typeof DeviceMotionEvent.requestPermission !== 'function') return 'missing iOS DeviceMotionEvent.requestPermission';
            if (typeof DeviceOrientationEvent.requestPermission !== 'function') return 'missing iOS DeviceOrientationEvent.requestPermission';
            if ('hasEnrolledInstrument' in PaymentRequest.prototype) return 'iOS leaked PaymentRequest.prototype.hasEnrolledInstrument';
            return 'OK';
        })()"#,
    );
    assert_eq!(ios_check, "OK");
}

#[test]
fn lazy_multi_nav_isolation_and_lifo_drop() {
    let client = chromia::net::HttpClient::new(&chrome_160_macos()).unwrap();
    for i in 0..8 {
        let mut rt = BrowserJsRuntime::with_options(
            Dom::new(),
            BrowserRuntimeOptions {
                stealth_profile: Some(chrome_160_macos()),
                http_client: Some(client.clone()),
                is_secure_context: true,
                enable_humanize: true,
                ..Default::default()
            },
        );
        let pristine = eval_rt(
            &mut rt,
            "String(typeof AudioContext === 'function' && !('__n1_leak__' in window) && Array.prototype.__n1_proto__ === undefined)",
        );
        assert_eq!(pristine, "true", "iteration {i} must start pristine");
        eval_rt(
            &mut rt,
            "window.__n1_leak__ = 123; window.AudioContext = 'mutated'; Array.prototype.__n1_proto__ = 7; void WebGLRenderingContext; void SVGPathElement;",
        );
        drop(rt);
    }
}
