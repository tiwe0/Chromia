//! Wave 9 Slice A unit & integration tests (`webidl::window_env`, `425..=453`):
//! - `Window -> Window.prototype -> WindowProperties -> EventTarget.prototype` chain
//! - `Screen`, `ScreenOrientation`, `VisualViewport`, `BarProp`, `External`,
//!   `LaunchQueue`, `Viewport`, `CrashReportContext`, `styleMedia`, `webkitURL`
//! - `window.chrome` (Desktop Chrome only; absent on Firefox & MobileIOS),
//!   `ApplePaySession` (macOS + SecureContext only), Gecko `mozInnerScreen*`,
//!   MobileIOS `orientation` / `ontouchstart` / omitted `hasEnrolledInstrument`
//! - Metrics, scroll (`scroll !== scrollTo`), dialogs, `postMessage`,
//!   `reportError`, `WebAssembly.{instantiate,compile}Streaming`,
//!   `Error.prepareStackTrace`, `SharedArrayBuffer` COI gate, `CSS.supports`,
//!   `Document.prototype.{startViewTransition,hasStorageAccess,requestStorageAccess,hasPrivateToken,hasRedemptionRecord}`
//! - `Scheduler`, `ReportingObserver`, `PressureObserver`, `PressureRecord`,
//!   `DocumentPictureInPicture`, `InputDeviceCapabilities`, Trusted Types,
//!   `EventCounts` (`performance.eventCounts`), `Notification`, `IdleDetector`,
//!   `EyeDropper`, `ViewTransition`, `PaymentRequest` + events
//! - Child realm distinctness, Worker isolation, warm-reuse reset & cyclic GC.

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
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::{StealthProfile, presets};
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;

fn make_runtime(
    profile: Option<StealthProfile>,
    is_worker: bool,
    is_secure: bool,
    coi: bool,
) -> JsRuntime {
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
        .put(StealthState::new_with_flags(profile, coi, is_secure));
    rt.op_state().borrow_mut().put(FetchState::new(None));
    rt.op_state().borrow_mut().put(CanvasState::new());
    rt.op_state().borrow_mut().put(WebGLState::new());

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
        webidl::window_env::install(scope, is_worker);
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

async fn eval_async_json(rt: &mut JsRuntime, script: &str) -> Value {
    let wrapped = format!(
        "globalThis.__res = null; (async () => {{ globalThis.__res = JSON.stringify(await (async () => {{ {script} }})()); }})();"
    );
    rt.execute_script("<test>", wrapped)
        .expect("async script launch failed");
    rt.run_event_loop(deno_core::PollEventLoopOptions::default())
        .await
        .expect("event loop failed");
    let raw = rt
        .execute_script("<test>", "globalThis.__res")
        .expect("read async result");
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, raw);
    let s = local.to_rust_string_lossy(scope);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid async JSON ({e}): {s}"))
}

#[tokio::test]
async fn slice_a_window_chain_screen_viewport_barprop_chrome_and_metrics() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true, false);
    let res = eval_json(
        &mut rt,
        r#"
        // 1. Exact Chrome-148 Window -> Window.prototype -> WindowProperties -> EventTarget.prototype
        const p1 = Object.getPrototypeOf(window);
        const p2 = Object.getPrototypeOf(p1);
        const p3 = Object.getPrototypeOf(p2);
        const chainOk = window instanceof Window
            && window instanceof EventTarget
            && p1 === Window.prototype
            && p2[Symbol.toStringTag] === 'WindowProperties'
            && typeof globalThis.WindowProperties === 'undefined'
            && p3 === EventTarget.prototype
            && Window.TEMPORARY === 0 && Window.PERSISTENT === 1
            && Window.prototype.TEMPORARY === 0 && Window.prototype.PERSISTENT === 1;

        // 2. Screen, ScreenOrientation, VisualViewport, BarProp, External, styleMedia
        const scrOk = screen instanceof Screen
            && screen instanceof EventTarget
            && screen === screen
            && screen.orientation instanceof ScreenOrientation
            && screen.orientation instanceof EventTarget
            && screen.orientation === screen.orientation
            && screen.orientation.type === 'landscape-primary'
            && screen.orientation.angle === 0
            && screen.width > 0 && screen.height > 0 && screen.colorDepth === 24;
        const vvOk = visualViewport instanceof VisualViewport
            && visualViewport instanceof EventTarget
            && visualViewport === visualViewport
            && visualViewport.width === innerWidth
            && visualViewport.height === innerHeight
            && visualViewport.scale === 1;
        const barsOk = ['locationbar','menubar','personalbar','scrollbars','statusbar','toolbar']
            .every((k) => window[k] instanceof BarProp && window[k].visible === true && window[k] === window[k]);
        const extOk = external instanceof External
            && external.IsSearchProviderInstalled() === 0
            && launchQueue instanceof LaunchQueue
            && viewport instanceof Viewport
            && crashReport instanceof CrashReportContext
            && styleMedia[Symbol.toStringTag] === 'StyleMedia'
            && styleMedia.type === 'screen'
            && webkitURL === URL;

        // 3. Scroll state & distinct `scroll !== scrollTo`
        scrollTo(120, 340);
        scrollBy({ left: 10, top: 20 });
        const scrollOk = scroll !== scrollTo
            && scroll.toString().includes('[native code]')
            && scrollTo.toString().includes('[native code]')
            && scrollX === 130 && scrollY === 360
            && pageXOffset === 130 && pageYOffset === 360;

        // 4. window.chrome shape (Desktop Chrome, NO chrome.runtime)
        const chromeKeys = Object.getOwnPropertyNames(chrome).sort().join(',');
        const appKeys = Object.getOwnPropertyNames(chrome.app).sort().join(',');
        const csi = chrome.csi();
        const lt = chrome.loadTimes();
        const chromeOk = chromeKeys === 'app,csi,loadTimes'
            && appKeys === 'InstallState,RunningState,getDetails,getIsInstalled,installState,isInstalled,runningState'
            && typeof chrome.runtime === 'undefined'
            && chrome.csi.toString().includes('[native code]')
            && chrome.loadTimes.toString().includes('[native code]')
            && csi.tran === 15
            && lt.wasFetchedViaSpdy === true
            && lt.connectionInfo === 'h2'
            && chrome.app.getDetails() === null
            && chrome.app.getIsInstalled() === false
            && chrome.app.runningState() === 'cannot_run';

        // 5. CSS.supports, SAB COI gate, Error.prepareStackTrace, dialogs, _chromia
        const cssOk = CSS[Symbol.toStringTag] === 'CSS'
            && CSS.supports('display', 'grid') === true
            && CSS.supports('display: flex') === true;
        const sabHidden = typeof SharedArrayBuffer === 'undefined';
        const stack = new Error('boom').stack;
        const stackOk = stack.includes('Error: boom') && !stack.includes('<bootstrap>') && !stack.includes('deno:');
        const dialogOk = open() === null && confirm('x') === true && prompt('x', 'def') === 'def' && prompt('x') === null && find() === false;
        const chromiaOk = !Object.keys(window).includes('_chromia')
            && typeof _chromia === 'object'
            && Array.isArray(_chromia.__drainCspViolations());

        return { chainOk, scrOk, vvOk, barsOk, extOk, scrollOk, chromeOk, cssOk, sabHidden, stackOk, dialogOk, chromiaOk };
        "#,
    );
    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "check {k} failed: {res}");
    }
}

#[tokio::test]
async fn slice_a_apis_trusted_types_event_counts_notifications_payment_and_async() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true, true);
    let res = eval_async_json(
        &mut rt,
        r#"
        // 1. Trusted Types
        const pol = trustedTypes.createPolicy('default', {
            createHTML: (s) => '<b>' + s + '</b>',
            createScript: (s) => s,
            createScriptURL: (s) => s,
        });
        const th = pol.createHTML('hi');
        const ts = pol.createScript('1+1');
        const tu = pol.createScriptURL('https://example.test/a.js');
        const ttOk = trustedTypes instanceof TrustedTypePolicyFactory
            && pol instanceof TrustedTypePolicy
            && trustedTypes.defaultPolicy === pol
            && trustedTypes.isHTML(th) && !trustedTypes.isHTML('hi')
            && trustedTypes.isScript(ts) && trustedTypes.isScriptURL(tu)
            && String(th) === '<b>hi</b>'
            && String(trustedTypes.emptyHTML) === ''
            && String(trustedTypes.emptyScript) === '';

        // 2. EventCounts (backing native performance.eventCounts!)
        let ecIllegal = false;
        try { new EventCounts(); } catch (e) { ecIllegal = e instanceof TypeError; }
        const ecOk = ecIllegal
            && performance.eventCounts instanceof EventCounts
            && performance.eventCounts.size >= 30
            && performance.eventCounts.has('click') === true
            && performance.eventCounts.get('click') === 0
            && Array.from(performance.eventCounts.keys()).includes('click');

        // 3. Scheduler + postMessage + reportError + ViewTransition + StorageAccess
        const taskRes = await scheduler.postTask(() => 42);
        await scheduler.yield();
        let gotMsg = null;
        window.addEventListener('message', (e) => { gotMsg = [e.data.n, e.origin]; });
        window.postMessage({ n: 7 }, '*');
        let gotErr = null;
        window.addEventListener('error', (e) => { gotErr = e.message; });
        reportError(new Error('reported-err'));
        await Promise.resolve();
        let vtRan = false;
        const vt = document.startViewTransition(() => { vtRan = true; });
        await vt.finished;
        const hasSa = await document.hasStorageAccess();
        let reqSaErr = '';
        try { await document.requestStorageAccess(); } catch (e) { reqSaErr = e.name; }
        let ptErr = '';
        try { await document.hasPrivateToken('https://issuer.test'); } catch (e) { ptErr = e.name; }

        // 4. Notification, PressureObserver, ReportingObserver, DocumentPictureInPicture,
        //    InputDeviceCapabilities, IdleDetector, EyeDropper
        const notif = new Notification('Hello', { body: 'World', requireInteraction: true });
        const nPerm = await Notification.requestPermission();
        const po = new PressureObserver(() => {});
        await po.observe('cpu');
        const ro = new ReportingObserver(() => {});
        const idc = new InputDeviceCapabilities({ firesTouchEvents: true });
        const idl = new IdleDetector();
        let idlErr = '';
        try { await idl.start(); } catch (e) { idlErr = e.name; }
        let eyeErr = '';
        try { await new EyeDropper().open(); } catch (e) { eyeErr = e.name; }
        let pipErr = '';
        try { await documentPictureInPicture.requestWindow(); } catch (e) { pipErr = e.name; }

        // 5. PaymentRequest + PaymentMethodChangeEvent (real Event subclass!)
        const pr = new PaymentRequest(
            [{ supportedMethods: 'https://google.com/pay' }],
            { total: { label: 'x', amount: { currency: 'USD', value: '1.00' } } },
        );
        const canPay = await pr.canMakePayment();
        const enrolled = await pr.hasEnrolledInstrument();
        let showErr = '';
        try { await pr.show(); } catch (e) { showErr = e.name; }
        const spc = await PaymentRequest.securePaymentConfirmationAvailability();
        const pme = new PaymentMethodChangeEvent('paymentmethodchange', {
            bubbles: true,
            methodName: 'https://google.com/pay',
            methodDetails: { k: 1 },
        });
        const payOk = PaymentRequest.length === 1
            && pr instanceof PaymentRequest && pr instanceof EventTarget
            && pr.id.length > 0 && canPay === true && enrolled === false
            && showErr === 'AbortError'
            && spc === 'unavailable-no-user-verifying-platform-authenticator'
            && pme instanceof PaymentMethodChangeEvent
            && pme instanceof PaymentRequestUpdateEvent
            && pme instanceof Event
            && pme.type === 'paymentmethodchange'
            && pme.bubbles === true
            && pme.methodName === 'https://google.com/pay'
            && pme.methodDetails.k === 1;

        // 6. WebAssembly.compileStreaming / instantiateStreaming with minimal valid WASM module
        const minWasm = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
        const fakeResp = { arrayBuffer: () => Promise.resolve(minWasm.buffer) };
        const mod = await WebAssembly.compileStreaming(Promise.resolve(fakeResp));
        const inst = await WebAssembly.instantiateStreaming(fakeResp);
        const wasmOk = mod instanceof WebAssembly.Module && inst.instance instanceof WebAssembly.Instance;

        return {
            ttOk, ecOk, taskRes, gotMsg, gotErr, vtOk: vt instanceof ViewTransition && vtRan,
            hasSa, reqSaErr, ptErr,
            notifOk: notif instanceof Notification && notif instanceof EventTarget
                && notif.title === 'Hello' && notif.body === 'World' && notif.requireInteraction === true
                && Notification.permission === 'default' && Notification.maxActions === 2 && nPerm === 'default',
            poOk: po instanceof PressureObserver && PressureObserver.knownSources[0] === 'cpu',
            roOk: ro instanceof ReportingObserver && Array.isArray(ro.takeRecords()),
            idcOk: idc instanceof InputDeviceCapabilities && idc.firesTouchEvents === true,
            idlErr, eyeErr, pipErr, payOk, wasmOk,
            coiSabPresent: typeof SharedArrayBuffer === 'function',
        };
        "#,
    )
    .await;
    assert_eq!(res["ttOk"], true);
    assert_eq!(res["ecOk"], true);
    assert_eq!(res["taskRes"], 42);
    assert_eq!(
        res["gotMsg"],
        serde_json::json!([7, "https://example.test"])
    );
    assert_eq!(res["gotErr"], "reported-err");
    assert_eq!(res["vtOk"], true);
    assert_eq!(res["hasSa"], false);
    assert_eq!(res["reqSaErr"], "NotAllowedError");
    assert_eq!(res["ptErr"], "NotSupportedError");
    assert_eq!(res["notifOk"], true);
    assert_eq!(res["poOk"], true);
    assert_eq!(res["roOk"], true);
    assert_eq!(res["idcOk"], true);
    assert_eq!(res["idlErr"], "NotAllowedError");
    assert_eq!(res["eyeErr"], "AbortError");
    assert_eq!(res["pipErr"], "NotAllowedError");
    assert_eq!(res["payOk"], true);
    assert_eq!(res["wasmOk"], true);
    assert_eq!(res["coiSabPresent"], true);
}

#[tokio::test]
async fn slice_a_profile_gating_insecure_context_and_worker_isolation() {
    // 1. Insecure Window: SC-only interfaces stripped, Notification.permission === "denied"
    let mut insec = make_runtime(Some(presets::chrome_160_windows()), false, false, false);
    let r1 = eval_json(
        &mut insec,
        r#"
        const scAbsent = [
            'PressureObserver', 'PressureRecord', 'DocumentPictureInPicture',
            'documentPictureInPicture', 'IdleDetector', 'EyeDropper',
            'PaymentRequest', 'PaymentResponse', 'PaymentRequestUpdateEvent',
            'PaymentMethodChangeEvent', 'ApplePaySession',
        ].every((k) => !(k in globalThis));
        return {
            scAbsent,
            isSecure: isSecureContext,
            notifPerm: Notification.permission,
            ttPresent: typeof trustedTypes === 'object',
            schedPresent: typeof scheduler === 'object',
        };
        "#,
    );
    assert_eq!(r1["scAbsent"], true);
    assert_eq!(r1["isSecure"], false);
    assert_eq!(r1["notifPerm"], "denied");
    assert_eq!(r1["ttPresent"], true);
    assert_eq!(r1["schedPresent"], true);

    // 2. macOS SecureContext -> ApplePaySession present; Linux/Windows -> absent
    let mut mac = make_runtime(Some(presets::chrome_160_macos()), false, true, false);
    let r_mac = eval_json(
        &mut mac,
        r#"
        return {
            present: typeof ApplePaySession === 'function',
            canPay: ApplePaySession.canMakePayments(),
            v3: ApplePaySession.supportsVersion(3),
            v99: ApplePaySession.supportsVersion(99),
            status0: ApplePaySession.STATUS_SUCCESS === 0,
        };
        "#,
    );
    assert_eq!(r_mac["present"], true);
    assert_eq!(r_mac["canPay"], true);
    assert_eq!(r_mac["v3"], true);
    assert_eq!(r_mac["v99"], false);
    assert_eq!(r_mac["status0"], true);

    // 3. Firefox UA -> NO window.chrome, YES mozInnerScreenX/Y
    let mut ff_prof = presets::chrome_160_linux();
    ff_prof.user_agent =
        "Mozilla/5.0 (X11; Linux x86_64; rv:135.0) Gecko/20100101 Firefox/135.0".to_string();
    let mut ff = make_runtime(Some(ff_prof), false, true, false);
    let r_ff = eval_json(
        &mut ff,
        r#"return { noChrome: !('chrome' in window), mx: mozInnerScreenX, my: mozInnerScreenY };"#,
    );
    assert_eq!(r_ff["noChrome"], true);
    assert_eq!(r_ff["mx"], 0);
    assert_eq!(r_ff["my"], 74);

    // 4. MobileIOS -> portrait orientation, NO chrome/IdleDetector/EyeDropper/hasEnrolledInstrument
    let mut ios = make_runtime(Some(presets::iphone_15_pro_safari_18()), false, true, false);
    let r_ios = eval_json(
        &mut ios,
        r#"
        return {
            noChrome: !('chrome' in window),
            noIdle: !('IdleDetector' in window),
            noEye: !('EyeDropper' in window),
            noEnrolled: !('hasEnrolledInstrument' in PaymentRequest.prototype),
            winOrient: window.orientation === 0,
            hasTouch: 'ontouchstart' in window,
            portrait: screen.orientation.type === 'portrait-primary',
        };
        "#,
    );
    for (k, v) in r_ios.as_object().unwrap() {
        assert_eq!(v, true, "MobileIOS check {k} failed: {r_ios}");
    }

    // 5. Worker isolation -> Window-only absent, shared Window+Worker present
    let mut worker = make_runtime(Some(presets::chrome_160_windows()), true, true, false);
    let r_w = eval_json(
        &mut worker,
        r#"
        const leaked = [
            'Window', 'Screen', 'ScreenOrientation', 'VisualViewport', 'BarProp',
            'External', 'DocumentPictureInPicture', 'InputDeviceCapabilities',
            'EventCounts', 'EyeDropper', 'ViewTransition', 'PaymentRequest',
            'PaymentResponse', 'PaymentRequestUpdateEvent', 'PaymentMethodChangeEvent',
            'LaunchQueue', 'Viewport', 'CrashReportContext', 'CSS', 'chrome',
        ].filter((k) => k in globalThis);
        const present = [
            'Scheduler', 'scheduler', 'ReportingObserver', 'PressureObserver',
            'PressureRecord', 'TrustedHTML', 'TrustedScript', 'TrustedScriptURL',
            'TrustedTypePolicy', 'TrustedTypePolicyFactory', 'trustedTypes',
            'Notification', 'IdleDetector', 'reportError',
        ].filter((k) => !(k in globalThis));
        return { leaked, missingShared: present };
        "#,
    );
    assert_eq!(r_w["leaked"], serde_json::json!([]));
    assert_eq!(r_w["missingShared"], serde_json::json!([]));
}

#[tokio::test]
async fn slice_a_child_realm_warm_reuse_and_cyclic_gc() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true, false);

    // 1. Child iframe realm gets distinct Window/Screen/VisualViewport/TrustedTypes
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_g = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_g_g) = create_child_realm(scope).expect("child realm");
        let child_g = v8::Local::new(scope, &child_g_g);
        for name in [
            "Window",
            "Screen",
            "VisualViewport",
            "BarProp",
            "Notification",
            "PaymentRequest",
            "TrustedTypePolicyFactory",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let pv = parent_g.get(scope, k.into()).unwrap();
            let cv = child_g.get(scope, k.into()).unwrap();
            assert!(cv.is_function(), "child realm missing {name}");
            assert!(!pv.strict_equals(cv), "child realm {name} must be distinct");
        }
    }

    // 2. Warm reuse clears scroll, name, status, trustedTypes.defaultPolicy, handlers
    let _ = eval_json(
        &mut rt,
        r#"
        scrollTo(50, 75);
        window.name = 'tab-1';
        window.status = 'busy';
        trustedTypes.createPolicy('default', { createHTML: (s) => s });
        screen.onchange = () => {};
        visualViewport.onresize = () => {};
        return { ok: true };
        "#,
    );
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::window_env::reset_for_reuse(scope);
    }
    let after_reset = eval_json(
        &mut rt,
        r#"
        return {
            sx: scrollX, sy: scrollY,
            name: window.name, status: window.status,
            defPol: trustedTypes.defaultPolicy === null,
            scrH: screen.onchange === null,
            vvH: visualViewport.onresize === null,
        };
        "#,
    );
    assert_eq!(after_reset["sx"], 0.0);
    assert_eq!(after_reset["sy"], 0.0);
    assert_eq!(after_reset["name"], "");
    assert_eq!(after_reset["status"], "");
    assert_eq!(after_reset["defPol"], true);
    assert_eq!(after_reset["scrH"], true);
    assert_eq!(after_reset["vvH"], true);

    // 3. Cyclic GC reclamation
    let baseline = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let _ = eval_json(
        &mut rt,
        r#"
        for (let i = 0; i < 80; i++) {
            const n = new Notification('t', { data: {} });
            n.data.self = n;
            n.onclick = () => n;
            const pr = new PaymentRequest(
                [{ supportedMethods: 'basic-card' }],
                { total: { label: 'a', amount: { currency: 'USD', value: '1' } } },
            );
            pr.onpaymentmethodchange = () => pr;
            const pme = new PaymentMethodChangeEvent('paymentmethodchange', { methodDetails: {} });
            pme.methodDetails.ev = pme;
        }
        return { ok: true };
        "#,
    );
    for _ in 0..5 {
        rt.v8_isolate().low_memory_notification();
    }
    let after_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "expected cyclic Slice A objects to be reclaimed (baseline={baseline}, after={after_gc})"
    );
}

#[tokio::test]
async fn slice_a_round1_coi_warm_reuse_exceptions_and_insecure_notifications() {
    // 1. P0: SharedArrayBuffer must be restored on warm reuse coi=false -> coi=true -> coi=false
    let mut rt_coi = make_runtime(Some(presets::chrome_160_windows()), false, true, false);
    let r0 = eval_json(
        &mut rt_coi,
        "return { coi: crossOriginIsolated, sabType: typeof SharedArrayBuffer };",
    );
    assert_eq!(r0["coi"], false);
    assert_eq!(r0["sabType"], "undefined");

    rt_coi
        .op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(
            Some(presets::chrome_160_windows()),
            true,
            true,
        ));
    {
        let ctx = rt_coi.main_context();
        v8::scope_with_context!(scope, rt_coi.v8_isolate(), &ctx);
        webidl::window_env::reset_for_reuse(scope);
    }
    let r1 = eval_json(
        &mut rt_coi,
        r#"
        const desc = Object.getOwnPropertyDescriptor(globalThis, 'SharedArrayBuffer');
        const sab = new SharedArrayBuffer(8);
        return {
            coi: crossOriginIsolated,
            sabType: typeof SharedArrayBuffer,
            byteLength: sab.byteLength,
            enumerable: desc?.enumerable ?? null,
            writable: desc?.writable ?? null,
            configurable: desc?.configurable ?? null,
        };
        "#,
    );
    assert_eq!(r1["coi"], true);
    assert_eq!(r1["sabType"], "function");
    assert_eq!(r1["byteLength"], 8);
    assert_eq!(r1["enumerable"], false);
    assert_eq!(r1["writable"], true);
    assert_eq!(r1["configurable"], true);

    rt_coi
        .op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(
            Some(presets::chrome_160_windows()),
            false,
            true,
        ));
    {
        let ctx = rt_coi.main_context();
        v8::scope_with_context!(scope, rt_coi.v8_isolate(), &ctx);
        webidl::window_env::reset_for_reuse(scope);
    }
    let r2 = eval_json(
        &mut rt_coi,
        "return { coi: crossOriginIsolated, sabType: typeof SharedArrayBuffer };",
    );
    assert_eq!(r2["coi"], false);
    assert_eq!(r2["sabType"], "undefined");

    // 2. P1: Pending V8 exception propagation across Window/Scheduler/Notification/Payment APIs
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true, false);
    let exc = eval_async_json(
        &mut rt,
        r#"
        const catchName = (fn) => {
            try { fn(); return 'no-throw'; } catch (e) { return `${e.name}:${e.message}`; }
        };
        scrollTo(12, 34);
        const scrollGetterErr = catchName(() => scrollTo({ get left() { throw new RangeError('scroll-left'); } }));
        const scrollSymErr = catchName(() => scrollTo(Symbol('x')));
        const scrollBySymErr = catchName(() => scrollBy(1, Symbol('y')));
        const scrollUnchanged = scrollX === 12 && scrollY === 34;

        let pmCount = 0;
        addEventListener('message', () => { pmCount++; });
        const pmOriginGetterErr = catchName(() =>
            postMessage('hi', { get targetOrigin() { throw new RangeError('pm-origin'); } }),
        );
        const pmOriginSymErr = catchName(() => postMessage('hi', { targetOrigin: Symbol('o') }));
        const pmTransferGetterErr = catchName(() =>
            postMessage('hi', { get transfer() { throw new RangeError('pm-transfer'); } }),
        );

        let schedDelayErr = 'no-reject';
        try {
            await scheduler.postTask(() => 1, { get delay() { throw new RangeError('sched-delay'); } });
        } catch (e) {
            schedDelayErr = `${e.name}:${e.message}`;
        }
        let schedSymDelayErr = 'no-reject';
        try {
            await scheduler.postTask(() => 1, { delay: Symbol('d') });
        } catch (e) {
            schedSymDelayErr = e.name;
        }
        let schedBadOptsErr = 'no-reject';
        try {
            await scheduler.postTask(() => 1, 123);
        } catch (e) {
            schedBadOptsErr = e.name;
        }

        const notifSymErr = catchName(() => new Notification('t', { body: Symbol('b') }));
        const notifGetterErr = catchName(() =>
            new Notification('t', { get body() { throw new RangeError('notif-body'); } }),
        );
        const prTotalGetterErr = catchName(() =>
            new PaymentRequest(
                [{ supportedMethods: 'basic-card' }],
                { get total() { throw new RangeError('pr-total'); } },
            ),
        );
        const prMethodGetterErr = catchName(() =>
            new PaymentRequest(
                [{ get supportedMethods() { throw new RangeError('pr-method'); } }],
                { total: { label: 'x', amount: { currency: 'USD', value: '1' } } },
            ),
        );
        const pmeSymErr = catchName(() =>
            new PaymentMethodChangeEvent('paymentmethodchange', { methodName: Symbol('m') }),
        );
        const pmeBubblesGetterErr = catchName(() =>
            new PaymentRequestUpdateEvent('shippingaddresschange', {
                get bubbles() { throw new RangeError('ev-bubbles'); },
            }),
        );
        const idcGetterErr = catchName(() =>
            new InputDeviceCapabilities({
                get firesTouchEvents() { throw new RangeError('idc-fires'); },
            }),
        );

        await new Promise((r) => setTimeout(r, 15));
        return {
            scrollGetterErr, scrollSymErr, scrollBySymErr, scrollUnchanged,
            pmOriginGetterErr, pmOriginSymErr, pmTransferGetterErr, pmCount,
            schedDelayErr, schedSymDelayErr, schedBadOptsErr,
            notifSymErr, notifGetterErr, prTotalGetterErr, prMethodGetterErr,
            pmeSymErr, pmeBubblesGetterErr, idcGetterErr,
        };
        "#,
    )
    .await;
    assert_eq!(exc["scrollGetterErr"], "RangeError:scroll-left");
    assert!(
        exc["scrollSymErr"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert!(
        exc["scrollBySymErr"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert_eq!(exc["scrollUnchanged"], true);
    assert_eq!(exc["pmOriginGetterErr"], "RangeError:pm-origin");
    assert!(
        exc["pmOriginSymErr"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert_eq!(exc["pmTransferGetterErr"], "RangeError:pm-transfer");
    assert_eq!(exc["pmCount"], 0);
    assert_eq!(exc["schedDelayErr"], "RangeError:sched-delay");
    assert_eq!(exc["schedSymDelayErr"], "TypeError");
    assert_eq!(exc["schedBadOptsErr"], "TypeError");
    assert!(
        exc["notifSymErr"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert_eq!(exc["notifGetterErr"], "RangeError:notif-body");
    assert_eq!(exc["prTotalGetterErr"], "RangeError:pr-total");
    assert_eq!(exc["prMethodGetterErr"], "RangeError:pr-method");
    assert!(exc["pmeSymErr"].as_str().unwrap().starts_with("TypeError:"));
    assert_eq!(exc["pmeBubblesGetterErr"], "RangeError:ev-bubbles");
    assert_eq!(exc["idcGetterErr"], "RangeError:idc-fires");

    // 3. P1: Notification.requestPermission() on insecure context resolves AND invokes callback with "denied"
    let mut rt_insec = make_runtime(Some(presets::chrome_160_windows()), false, false, false);
    let insec = eval_async_json(
        &mut rt_insec,
        r#"
        let cbVal = null;
        const pVal = await Notification.requestPermission((v) => { cbVal = v; });
        await Promise.resolve();
        return { perm: Notification.permission, pVal, cbVal };
        "#,
    )
    .await;
    assert_eq!(insec["perm"], "denied");
    assert_eq!(insec["pVal"], "denied");
    assert_eq!(insec["cbVal"], "denied");
}
