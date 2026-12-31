//! Wave 10 Slice A unit & integration tests (`webidl::surface_stubs`):
//! - Native `[native code]` constructors & exact Chrome 148 `length` / `name` /
//!   `Symbol.toStringTag` / `Illegal constructor` semantics
//! - Multi-level prototype & constructor inheritance chains across both
//!   `WebIdlStore` native parents and table-internal parents
//! - Legacy `webkit*` constructor aliases & `webkit*FileSystem*` callbacks
//! - W3C `NodeFilter` (16 constants, no `.prototype`, `new` throws not-a-ctor)
//! - 120 Window `on*` event handler slots (Window-only, absent in Worker)
//! - `[SecureContext]` HTTP↔HTTPS warm-reuse restoration
//! - `MobileIOS` Safari pruning & non-iOS restoration
//! - Worker exposure vs Window-only exclusion (including `CSSSkewX` parent chain)
//! - Child iframe realm distinctness & GC safety.

use chromia::dom::Dom;
use chromia::js_runtime::extensions::canvas_ext::{CanvasState, canvas_extension};
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::crypto_ext::crypto_extension;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::fetch_ext::{FetchState, fetch_extension};
use chromia::js_runtime::extensions::layout_ext::layout_extension;
use chromia::js_runtime::extensions::nav_ext::{NavSignal, nav_extension};
use chromia::js_runtime::extensions::perf_ext::{PerfState, perf_extension};
use chromia::js_runtime::extensions::stealth_ext::{StealthState, stealth_extension};
use chromia::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use chromia::js_runtime::extensions::webgl_ext::{WebGLState, webgl_extension};
use chromia::js_runtime::extensions::worker_ext::{WorkerOwnership, worker_extension};
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::stealth::{StealthProfile, presets};
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;

fn make_runtime(profile: Option<StealthProfile>, is_worker: bool, is_secure: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![
            console_extension::init(),
            crypto_extension::init(),
            dom_extension::init(),
            timer_extension::init(),
            stealth_extension::init(),
            fetch_extension::init(),
            canvas_extension::init(),
            layout_extension::init(),
            webgl_extension::init(),
            worker_extension::init(),
            perf_extension::init(),
            nav_extension::init(),
        ],
        ..Default::default()
    });
    let mut dom_state = DomState::new(Dom::new());
    dom_state = dom_state.with_base_url(url::Url::parse("https://example.test/app").unwrap());
    rt.op_state().borrow_mut().put(dom_state);
    rt.op_state().borrow_mut().put(TimerState::new());
    rt.op_state().borrow_mut().put(PerfState::new());
    rt.op_state().borrow_mut().put(NavSignal::new());
    rt.op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(profile, false, is_secure));
    rt.op_state().borrow_mut().put(FetchState::new(None));
    rt.op_state().borrow_mut().put(CanvasState::new());
    rt.op_state().borrow_mut().put(WebGLState::new());
    rt.op_state().borrow_mut().put(WorkerOwnership::default());

    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::install_wave4(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
        webidl::install_wave6(scope, is_worker);
        webidl::install_wave7(scope, is_worker);
        webidl::install_wave8(scope, is_worker);
        webidl::install_wave9(scope, is_worker);
        webidl::surface_stubs::install(scope, is_worker);
    }
    rt
}

fn eval_json(rt: &mut JsRuntime, script: &str) -> Value {
    let wrapped = format!("JSON.stringify((() => {{ {script} }})())");
    let raw = rt
        .execute_script("<test>", wrapped)
        .expect("script execution failed");
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, raw);
    let s = local.to_rust_string_lossy(scope);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON ({e}): {s}"))
}

#[tokio::test]
async fn surface_stubs_native_chains_aliases_nodefilter_and_on_handlers() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true);
    let res = eval_json(
        &mut rt,
        r#"
        const checkNative = (name) => {
            const C = globalThis[name];
            return typeof C === 'function'
                && Function.prototype.toString.call(C) === `function ${C.name}() { [native code] }`;
        };
        const samples = [
            'Sensor', 'Accelerometer', 'LinearAccelerationSensor',
            'CSSMediaRule', 'CSSConditionRule', 'CSSGroupingRule',
            'CSSMathClamp', 'CSSMathValue', 'CSSNumericValue', 'CSSStyleValue',
            'CSSRotate', 'CSSTransformComponent',
            'XRCubeLayer', 'XRCompositionLayer', 'XRLayer',
            'MIDIAccess', 'MIDIInput', 'MIDIPort', 'MIDIConnectionEvent',
            'TaskController', 'TaskSignal', 'TaskPriorityChangeEvent',
            'WebTransport', 'WebTransportError', 'QuotaExceededError',
            'VideoDecoder', 'VideoEncoder', 'CSSPseudoElement',
            'SharedStorageSetMethod', 'SharedStorageModifierMethod',
            'FileSystemFileHandle', 'FileSystemHandle', 'FileSystemWritableFileStream',
            'PictureInPictureWindow', 'SnapEvent', 'LanguageModel',
        ];
        const nonNative = samples.filter((n) => !checkNative(n));

        // Multi-level prototype & constructor inheritance chains
        const protoChains = {
            cssMedia: Object.getPrototypeOf(CSSMediaRule.prototype) === CSSConditionRule.prototype
                && Object.getPrototypeOf(CSSConditionRule.prototype) === CSSGroupingRule.prototype
                && Object.getPrototypeOf(CSSGroupingRule.prototype) === CSSRule.prototype,
            cssMediaCtor: Object.getPrototypeOf(CSSMediaRule) === CSSConditionRule
                && Object.getPrototypeOf(CSSConditionRule) === CSSGroupingRule
                && Object.getPrototypeOf(CSSGroupingRule) === CSSRule,
            sensor: Object.getPrototypeOf(LinearAccelerationSensor.prototype) === Accelerometer.prototype
                && Object.getPrototypeOf(Accelerometer.prototype) === Sensor.prototype
                && Object.getPrototypeOf(Sensor.prototype) === EventTarget.prototype,
            xr: Object.getPrototypeOf(XRCubeLayer.prototype) === XRCompositionLayer.prototype
                && Object.getPrototypeOf(XRCompositionLayer.prototype) === XRLayer.prototype
                && Object.getPrototypeOf(XRLayer.prototype) === EventTarget.prototype,
            midi: Object.getPrototypeOf(MIDIInput.prototype) === MIDIPort.prototype
                && Object.getPrototypeOf(MIDIPort.prototype) === EventTarget.prototype
                && Object.getPrototypeOf(MIDIConnectionEvent.prototype) === Event.prototype,
            domEx: Object.getPrototypeOf(WebTransportError.prototype) === DOMException.prototype
                && Object.getPrototypeOf(QuotaExceededError.prototype) === DOMException.prototype,
            fsWritable: Object.getPrototypeOf(FileSystemWritableFileStream.prototype) === WritableStream.prototype,
            task: Object.getPrototypeOf(TaskController.prototype) === AbortController.prototype
                && Object.getPrototypeOf(TaskSignal.prototype) === AbortSignal.prototype,
            audio: Object.getPrototypeOf(ConstantSourceNode.prototype) === AudioScheduledSourceNode.prototype
                && Object.getPrototypeOf(ConvolverNode.prototype) === AudioNode.prototype,
        };

        // Exact Chrome 148 ctor lengths & Illegal constructor throw
        const lengths = {
            CSSMathClamp: CSSMathClamp.length,
            CSSUnitValue: CSSUnitValue.length,
            AudioDecoder: AudioDecoder.length,
            WebTransport: WebTransport.length,
            Sensor: Sensor.length,
        };
        let illegalMsg = '';
        try { new Sensor(); } catch (e) { illegalMsg = `${e.name}:${e.message}`; }

        // Legacy webkit* aliases (strict identity === target)
        const aliases = {
            ms: webkitMediaStream === MediaStream && webkitMediaStream.name === 'MediaStream',
            rtc: webkitRTCPeerConnection === RTCPeerConnection,
            sg: webkitSpeechGrammar === SpeechGrammar,
            sgl: webkitSpeechGrammarList === SpeechGrammarList,
            sr: webkitSpeechRecognition === SpeechRecognition,
            sre: webkitSpeechRecognitionError === SpeechRecognitionErrorEvent,
            srev: webkitSpeechRecognitionEvent === SpeechRecognitionEvent,
        };

        // NodeFilter (no .prototype, 16 constants, new throws not-a-constructor)
        let nfNewErr = '';
        try { new NodeFilter(); } catch (e) { nfNewErr = e.name; }
        let nfCallErr = '';
        try { NodeFilter(); } catch (e) { nfCallErr = `${e.name}:${e.message}`; }
        const nodeFilter = {
            isFn: typeof NodeFilter === 'function',
            native: Function.prototype.toString.call(NodeFilter) === 'function NodeFilter() { [native code] }',
            hasProto: 'prototype' in NodeFilter,
            nfNewErr,
            nfCallErr,
            showAll: NodeFilter.SHOW_ALL,
            showText: NodeFilter.SHOW_TEXT,
            accept: NodeFilter.FILTER_ACCEPT,
            skip: NodeFilter.FILTER_SKIP,
        };

        // webkit*FileSystem* global callbacks
        const wkFs = {
            reqLen: webkitRequestFileSystem.length,
            resLen: webkitResolveLocalFileSystemURL.length,
            reqHasProto: 'prototype' in webkitRequestFileSystem,
            noSyncInWin: typeof webkitRequestFileSystemSync === 'undefined'
                && typeof webkitResolveLocalFileSystemSyncURL === 'undefined',
        };

        // Window on* handler slots
        const onSlots = ['onclick', 'onscroll', 'onanimationend', 'onpointerdown', 'onwheel']
            .every((k) => {
                const d = Object.getOwnPropertyDescriptor(globalThis, k);
                return d && d.value === null && d.writable && d.enumerable && d.configurable;
            });

        return { nonNative, protoChains, lengths, illegalMsg, aliases, nodeFilter, wkFs, onSlots };
        "#,
    );

    assert_eq!(res["nonNative"], serde_json::json!([]));
    for (k, v) in res["protoChains"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "protoChain.{k} failed: {res}");
    }
    assert_eq!(res["lengths"]["CSSMathClamp"], 3);
    assert_eq!(res["lengths"]["CSSUnitValue"], 2);
    assert_eq!(res["lengths"]["AudioDecoder"], 1);
    assert_eq!(res["lengths"]["WebTransport"], 1);
    assert_eq!(res["lengths"]["Sensor"], 0);
    assert!(
        res["illegalMsg"]
            .as_str()
            .unwrap()
            .contains("Illegal constructor"),
        "unexpected illegalMsg: {}",
        res["illegalMsg"]
    );
    for (k, v) in res["aliases"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "alias.{k} failed");
    }
    assert_eq!(res["nodeFilter"]["isFn"], true);
    assert_eq!(res["nodeFilter"]["native"], true);
    assert_eq!(res["nodeFilter"]["hasProto"], false);
    assert_eq!(res["nodeFilter"]["nfNewErr"], "TypeError");
    assert_eq!(
        res["nodeFilter"]["nfCallErr"],
        "TypeError:Illegal constructor"
    );
    assert_eq!(res["nodeFilter"]["showAll"], 0xFFFF_FFFF_u64);
    assert_eq!(res["nodeFilter"]["showText"], 4);
    assert_eq!(res["nodeFilter"]["accept"], 1);
    assert_eq!(res["nodeFilter"]["skip"], 3);
    assert_eq!(res["wkFs"]["reqLen"], 3);
    assert_eq!(res["wkFs"]["resLen"], 2);
    assert_eq!(res["wkFs"]["reqHasProto"], false);
    assert_eq!(res["wkFs"]["noSyncInWin"], true);
    assert_eq!(res["onSlots"], true);
}

#[tokio::test]
async fn surface_stubs_secure_context_warm_reuse_ios_pruning_worker_and_child_realm() {
    // 1. Insecure -> Secure -> Insecure warm-reuse gating
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, false);
    let r_insec = eval_json(
        &mut rt,
        r#"
        const scHidden = [
            'Sensor', 'Accelerometer', 'WebTransport', 'USBDevice', 'HIDDevice',
            'SerialPort', 'FileSystemFileHandle', 'AudioDecoder', 'VideoEncoder',
            'MIDIAccess', 'XRSession', 'CSSPseudoElement',
        ].filter((k) => k in globalThis);
        const nonScPresent = [
            'CSSMediaRule', 'Animation', 'DataTransfer', 'SpeechRecognition', 'NodeFilter',
        ].filter((k) => !(k in globalThis));
        return { scHidden, nonScPresent };
        "#,
    );
    assert_eq!(r_insec["scHidden"], serde_json::json!([]));
    assert_eq!(r_insec["nonScPresent"], serde_json::json!([]));

    // Transition to SecureContext + warm reuse
    rt.op_state().borrow_mut().put(StealthState::new_with_flags(
        Some(presets::chrome_160_windows()),
        false,
        true,
    ));
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::surface_stubs::reset_for_reuse(scope);
    }
    let r_sec = eval_json(
        &mut rt,
        r#"
        const restored = [
            'Sensor', 'Accelerometer', 'WebTransport', 'USBDevice', 'HIDDevice',
            'SerialPort', 'FileSystemFileHandle', 'AudioDecoder', 'VideoEncoder',
            'MIDIAccess', 'XRSession', 'CSSPseudoElement',
        ].every((k) => typeof globalThis[k] === 'function');
        const chainOk = Object.getPrototypeOf(Accelerometer.prototype) === Sensor.prototype
            && Object.getPrototypeOf(Accelerometer) === Sensor;
        return { restored, chainOk };
        "#,
    );
    assert_eq!(r_sec["restored"], true);
    assert_eq!(r_sec["chainOk"], true);

    // 2. Child iframe realm gets realm-distinct native surface constructors
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_g = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_g_g) = create_child_realm(scope).expect("child realm");
        let child_g = v8::Local::new(scope, &child_g_g);
        for name in [
            "Sensor",
            "Accelerometer",
            "CSSMediaRule",
            "WebTransport",
            "NodeFilter",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let pv = parent_g.get(scope, k.into()).unwrap();
            let cv = child_g.get(scope, k.into()).unwrap();
            assert!(cv.is_function(), "child realm missing {name}");
            assert!(!pv.strict_equals(cv), "child realm {name} must be distinct");
        }
    }

    // 3. MobileIOS Safari prunes declined APIs & speech recognition aliases
    let mut rt_ios = make_runtime(Some(presets::iphone_15_pro_safari_18()), false, true);
    let r_ios = eval_json(
        &mut rt_ios,
        r#"
        const leaked = [
            'USBDevice', 'USBInterface', 'HIDDevice', 'SerialPort',
            'Sensor', 'Accelerometer', 'Gyroscope', 'MIDIAccess',
            'SpeechRecognition', 'SpeechRecognitionEvent', 'SpeechRecognitionErrorEvent',
            'webkitSpeechRecognition', 'webkitSpeechRecognitionEvent', 'webkitSpeechRecognitionError',
        ].filter((k) => k in globalThis);
        const kept = ['CSSMediaRule', 'Animation', 'NodeFilter', 'webkitMediaStream']
            .every((k) => typeof globalThis[k] === 'function');
        return { leaked, kept };
        "#,
    );
    assert_eq!(r_ios["leaked"], serde_json::json!([]));
    assert_eq!(r_ios["kept"], true);

    // 4. DedicatedWorker exposes Worker stubs (including CSSSkewX/Y w/ hidden parent)
    //    and excludes Window-only stubs, NodeFilter, aliases, and on* slots
    let mut rt_w = make_runtime(Some(presets::chrome_160_windows()), true, true);
    let r_w = eval_json(
        &mut rt_w,
        r#"
        const present = [
            'FileReaderSync', 'FileSystemSyncAccessHandle', 'RTCRtpScriptTransformer',
            'RTCTransformEvent', 'WebTransport', 'AudioDecoder', 'VideoDecoder',
            'VideoEncoder', 'TaskController', 'TaskSignal', 'CSSSkewX', 'CSSSkewY',
            'webkitRequestFileSystem', 'webkitResolveLocalFileSystemURL',
            'webkitRequestFileSystemSync', 'webkitResolveLocalFileSystemSyncURL',
        ].filter((k) => typeof globalThis[k] !== 'function');
        const leaked = [
            'CSSMediaRule', 'CSSTransformComponent', 'Animation', 'MIDIAccess',
            'XRSession', 'NodeFilter', 'webkitMediaStream', 'onclick', 'onscroll',
        ].filter((k) => k in globalThis);
        const skewParentTag = Object.getPrototypeOf(CSSSkewX.prototype)[Symbol.toStringTag];
        return { present, leaked, skewParentTag };
        "#,
    );
    assert_eq!(r_w["present"], serde_json::json!([]));
    assert_eq!(r_w["leaked"], serde_json::json!([]));
    assert_eq!(r_w["skewParentTag"], "CSSTransformComponent");
}

#[tokio::test]
async fn constructors_refuse_a_call_like_chrome() {
    const NOT_HERE: &str = "Illegal constructor";
    const WITHOUT_NEW: &str = "Failed to construct 'X': Please use the 'new' operator, \
        this DOM object constructor cannot be called as a function.";
    const WITH_NEW: &str = "Failed to construct 'X': Illegal constructor";

    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true);
    // What Chrome 159 says to `new X()` and to `X()`.
    for (name, with_new, without_new) in [
        ("Node", WITH_NEW, NOT_HERE),
        ("Attr", WITH_NEW, NOT_HERE),
        ("HTMLUnknownElement", WITH_NEW, NOT_HERE),
        ("HTMLDivElement", WITH_NEW, WITHOUT_NEW),
        ("Sensor", WITH_NEW, NOT_HERE),
        (
            "AnimationPlaybackEvent",
            "Failed to construct 'X': 1 argument required, but only 0 present.",
            WITHOUT_NEW,
        ),
        (
            "CSSUnitValue",
            "Failed to construct 'X': 2 arguments required, but only 0 present.",
            WITHOUT_NEW,
        ),
    ] {
        let said = eval_json(
            &mut rt,
            &format!(
                "const said = (f) => {{ try {{ f(); }} catch (e) {{ return e.message; }} }};
                 return [said(() => new {name}()), said(() => {name}())];"
            ),
        );
        let expected =
            [with_new, without_new].map(|said| said.replace("'X'", &format!("'{name}'")));
        assert_eq!(said, serde_json::json!(expected));
    }
    drop(rt);

    let mut worker = make_runtime(Some(presets::chrome_160_windows()), true, true);
    let said = eval_json(
        &mut worker,
        "try { FileReaderSync(); } catch (e) { return e.message; }",
    );
    assert_eq!(
        said,
        WITHOUT_NEW.replace("'X'", "'FileReaderSync'").as_str()
    );
}
