//! Native WebIDL Wave 9 parity: all 85 Window/Worker interfaces (`InterfaceId
//! 425..=509`: Window/WindowProperties/Screen/VisualViewport/BarProp/External/
//! chrome/Window APIs, full Navigator & WorkerNavigator ecosystem, native
//! Intl/Date TZ wrappers, and native Worker/SharedWorker/WorkerGlobalScope/
//! WorkerLocation/ServiceWorker*), insecure-context gating, Worker exclusion,
//! V8 snapshot restore, 100-graph cyclic GC reclamation, and Chrome 148
//! differential parity.

mod chrome_diff;
mod worker_sw_tests;

use chromia::Page;
use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::snapshot::get_snapshot;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::v8;
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE9_WINDOW_80_JS: &str = r#"[
    'Window', 'Screen', 'ScreenOrientation', 'VisualViewport', 'BarProp',
    'External', 'Scheduler', 'ReportingObserver', 'PressureObserver',
    'PressureRecord', 'DocumentPictureInPicture', 'InputDeviceCapabilities',
    'TrustedHTML', 'TrustedScript', 'TrustedScriptURL', 'TrustedTypePolicy',
    'TrustedTypePolicyFactory', 'EventCounts', 'Notification', 'IdleDetector',
    'EyeDropper', 'ViewTransition', 'PaymentRequest', 'PaymentResponse',
    'PaymentRequestUpdateEvent', 'PaymentMethodChangeEvent', 'LaunchQueue',
    'Viewport', 'CrashReportContext',
    'Navigator', 'NavigatorUAData', 'PluginArray', 'Plugin', 'MimeTypeArray',
    'MimeType', 'Permissions', 'PermissionStatus', 'Geolocation',
    'GeolocationPosition', 'GeolocationCoordinates', 'GeolocationPositionError',
    'Clipboard', 'BatteryManager', 'NetworkInformation', 'UserActivation',
    'LockManager', 'Lock', 'WakeLock', 'WakeLockSentinel', 'Credential',
    'CredentialsContainer', 'PublicKeyCredential', 'AuthenticatorResponse',
    'AuthenticatorAttestationResponse', 'AuthenticatorAssertionResponse',
    'IdentityCredential', 'IdentityProvider', 'Keyboard', 'KeyboardLayoutMap',
    'VirtualKeyboard', 'DevicePosture', 'WindowControlsOverlay', 'Scheduling',
    'NavigatorManagedData', 'Ink', 'NavigatorLogin', 'Bluetooth', 'USB',
    'HID', 'Serial', 'XRSystem', 'Gamepad', 'MediaKeySystemAccess',
    'MediaKeys', 'MediaKeySession',
    'Worker', 'SharedWorker', 'ServiceWorker', 'ServiceWorkerContainer',
    'ServiceWorkerRegistration'
]"#;

pub(crate) const WAVE9_WORKER_26_JS: &str = r#"[
    'Scheduler', 'ReportingObserver', 'PressureObserver', 'PressureRecord',
    'TrustedHTML', 'TrustedScript', 'TrustedScriptURL', 'TrustedTypePolicy',
    'TrustedTypePolicyFactory', 'Notification', 'IdleDetector',
    'WorkerNavigator', 'NavigatorUAData', 'Permissions', 'PermissionStatus',
    'NetworkInformation', 'UserActivation', 'LockManager', 'Lock',
    'USB', 'HID', 'Serial',
    'Worker', 'WorkerGlobalScope', 'DedicatedWorkerGlobalScope',
    'WorkerLocation', 'ServiceWorkerRegistration'
]"#;

pub(crate) const WAVE9_WINDOW_ONLY_58_JS: &str = r#"[
    'Window', 'Screen', 'ScreenOrientation', 'VisualViewport', 'BarProp',
    'External', 'DocumentPictureInPicture', 'InputDeviceCapabilities',
    'EventCounts', 'EyeDropper', 'ViewTransition', 'PaymentRequest',
    'PaymentResponse', 'PaymentRequestUpdateEvent', 'PaymentMethodChangeEvent',
    'LaunchQueue', 'Viewport', 'CrashReportContext',
    'Navigator', 'PluginArray', 'Plugin', 'MimeTypeArray', 'MimeType',
    'Geolocation', 'GeolocationPosition', 'GeolocationCoordinates',
    'GeolocationPositionError', 'Clipboard', 'BatteryManager',
    'WakeLock', 'WakeLockSentinel', 'Credential', 'CredentialsContainer',
    'PublicKeyCredential', 'AuthenticatorResponse',
    'AuthenticatorAttestationResponse', 'AuthenticatorAssertionResponse',
    'IdentityCredential', 'IdentityProvider', 'Keyboard', 'KeyboardLayoutMap',
    'VirtualKeyboard', 'DevicePosture', 'WindowControlsOverlay', 'Scheduling',
    'NavigatorManagedData', 'Ink', 'NavigatorLogin', 'Bluetooth',
    'XRSystem', 'Gamepad', 'MediaKeySystemAccess', 'MediaKeys',
    'MediaKeySession', 'SharedWorker', 'ServiceWorker',
    'ServiceWorkerContainer', 'SharedWorkerGlobalScope'
]"#;

pub(crate) async fn eval_json_at_url(url: &str, script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head></head><body></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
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
                globalThis.__w9Out = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__w9Out = JSON.stringify({{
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
            .evaluate("typeof globalThis.__w9Out === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page
        .evaluate("globalThis.__w9Out || '{\"ok\":false,\"err\":\"timeout\"}'")
        .expect("read __w9Out");
    let env: Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad JSON ({e}): {raw}"));
    assert_eq!(env["ok"], true, "async probe threw: {}", env["err"]);
    env["value"].clone()
}

#[tokio::test]
async fn wave9_all_80_window_interfaces_and_chains_are_native_code() {
    let body = format!(
        r#"
        const names = {WAVE9_WINDOW_80_JS};
        const bad = [];
        for (const n of names) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ bad.push([n, 'missing']); continue; }}
            const ts = Function.prototype.toString.call(C);
            if (ts !== `function ${{n}}() {{ [native code] }}`) bad.push([n, 'tostring', ts]);
            const d = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!d || !d.writable || d.enumerable || !d.configurable) bad.push([n, 'desc']);
            if (C.prototype[Symbol.toStringTag] !== n) bad.push([n, 'tag', C.prototype[Symbol.toStringTag]]);
        }}

        // Chrome 148 Window prototype chain:
        // window -> Window.prototype -> WindowProperties -> EventTarget.prototype -> Object.prototype
        const p1 = Object.getPrototypeOf(window);
        const p2 = Object.getPrototypeOf(p1);
        const p3 = Object.getPrototypeOf(p2);
        const winChainOk = p1 === Window.prototype
            && p2[Symbol.toStringTag] === 'WindowProperties'
            && p3 === EventTarget.prototype
            && Object.getPrototypeOf(p3) === Object.prototype;

        // Verified Chrome 148 inheritance chains
        const chainsOk = Object.getPrototypeOf(Screen.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(ScreenOrientation.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(VisualViewport.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(Clipboard.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(Keyboard.prototype) === Object.prototype
            && Object.getPrototypeOf(Worker.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(SharedWorker.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(ServiceWorker.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(ServiceWorkerContainer.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(ServiceWorkerRegistration.prototype) === EventTarget.prototype
            && Object.getPrototypeOf(PublicKeyCredential.prototype) === Credential.prototype
            && Object.getPrototypeOf(PaymentMethodChangeEvent.prototype) === PaymentRequestUpdateEvent.prototype
            && Object.getPrototypeOf(PaymentRequestUpdateEvent.prototype) === Event.prototype;

        // Zero JS bridge hook leaks & scroll !== scrollTo
        const noHookLeaks = [
            '__bo_get_storage_manager', '__bo_bind_storage_manager',
            '__bo_get_gpu', '__bo_bind_gpu',
            '__bo_get_media_devices', '__bo_bind_media_devices',
            '__bo_get_media_session', '__bo_bind_media_session',
            '__bo_get_media_capabilities', '__bo_bind_media_capabilities',
            '__bo_wire_serialize', '__bo_wire_deserialize',
            '__bo_bind_wire_serialize', '__bo_bind_wire_deserialize',
        ].every((k) => !(k in globalThis));

        const distinctScroll = window.scroll !== window.scrollTo
            && typeof window.chrome === 'object'
            && !('runtime' in window.chrome)
            && typeof CSS === 'object'
            && CSS.supports('display', 'grid') === true;

        return {{ count: names.length, bad, winChainOk, chainsOk, noHookLeaks, distinctScroll }};
        "#
    );
    let res = eval_json_at_url("https://example.com/app", &body).await;
    assert_eq!(res["count"], 80);
    assert_eq!(res["bad"].as_array().unwrap().len(), 0, "bad: {res:#}");
    assert_eq!(res["winChainOk"], true, "{res:#}");
    assert_eq!(res["chainsOk"], true, "{res:#}");
    assert_eq!(res["noHookLeaks"], true, "{res:#}");
    assert_eq!(res["distinctScroll"], true, "{res:#}");
}

#[tokio::test]
async fn wave9_worker_exposure_and_window_only_exclusion() {
    let body = format!(
        r#"
        const workerSrc = `
            const expected = {WAVE9_WORKER_26_JS};
            const forbidden = {WAVE9_WINDOW_ONLY_58_JS};
            const missing = [];
            for (const n of expected) {{
                const C = self[n];
                if (typeof C !== 'function') {{ missing.push([n, typeof C]); continue; }}
                const ts = Function.prototype.toString.call(C);
                if (!ts.includes('[native code]')) missing.push([n, 'not-native', ts]);
            }}
            const leaked = forbidden.filter((n) => n in self);
            const scopeOk = (self instanceof DedicatedWorkerGlobalScope)
                && (self instanceof WorkerGlobalScope)
                && (self instanceof EventTarget)
                && DedicatedWorkerGlobalScope.TEMPORARY === 0
                && DedicatedWorkerGlobalScope.PERSISTENT === 1
                && (location instanceof WorkerLocation)
                && Object.getOwnPropertyNames(location).length === 0
                && (navigator instanceof WorkerNavigator)
                && Object.getOwnPropertyNames(navigator).length === 0
                && typeof self.onclick === 'undefined';
            const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
            self.postMessage({{ missing, leaked, scopeOk, tz }});
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], {{ type: 'application/javascript' }}));
        return await new Promise((resolve, reject) => {{
            const w = new Worker(url);
            w.onmessage = (e) => {{ w.terminate(); URL.revokeObjectURL(url); resolve(e.data); }};
            w.onerror = (e) => {{ w.terminate(); reject(new Error(e.message || 'worker err')); }};
        }});
        "#
    );
    let res = eval_async_json_at_url("https://example.com/app", &body).await;
    assert_eq!(
        res["missing"].as_array().unwrap().len(),
        0,
        "missing in worker: {res:#}"
    );
    assert_eq!(
        res["leaked"].as_array().unwrap().len(),
        0,
        "leaked into worker: {res:#}"
    );
    assert_eq!(res["scopeOk"], true, "{res:#}");
    assert_eq!(res["tz"], "America/New_York", "{res:#}");
}

#[tokio::test]
async fn wave9_insecure_context_hides_secure_only_interfaces() {
    let res = eval_json_at_url(
        "http://example.com/app",
        r#"
        const hidden = [
            'ServiceWorker', 'ServiceWorkerContainer', 'ServiceWorkerRegistration',
            'Clipboard', 'BatteryManager', 'LockManager', 'Lock', 'WakeLock',
            'WakeLockSentinel', 'Credential', 'CredentialsContainer',
            'PublicKeyCredential', 'Keyboard', 'KeyboardLayoutMap',
            'VirtualKeyboard', 'DevicePosture', 'NavigatorManagedData',
            'NavigatorLogin', 'Bluetooth', 'USB', 'HID', 'Serial', 'XRSystem',
            'IdleDetector', 'EyeDropper', 'PaymentRequest', 'PaymentResponse',
            'DocumentPictureInPicture', 'PressureObserver', 'PressureRecord',
        ].filter((k) => k in globalThis);

        const kept = [
            'Window', 'Screen', 'Navigator', 'Worker', 'SharedWorker',
            'Notification', 'NetworkInformation', 'Permissions', 'PermissionStatus',
            'UserActivation', 'ReportingObserver', 'Scheduler', 'ViewTransition',
            'TrustedTypePolicyFactory',
        ].filter((k) => typeof globalThis[k] !== 'function');

        const navHidden = [
            'userAgentData', 'deviceMemory', 'getBattery', 'serviceWorker',
            'clipboard', 'gpu', 'storage', 'requestMediaKeySystemAccess',
            'getUserMedia',
        ].filter((k) => k in navigator);

        return { isSecureContext, hidden, kept, navHidden };
        "#,
    )
    .await;
    assert_eq!(res["isSecureContext"], false, "{res:#}");
    assert_eq!(res["hidden"].as_array().unwrap().len(), 0, "{res:#}");
    assert_eq!(res["kept"].as_array().unwrap().len(), 0, "{res:#}");
    assert_eq!(res["navHidden"].as_array().unwrap().len(), 0, "{res:#}");
}

#[tokio::test]
async fn wave9_snapshot_restore_preserves_all_80_interfaces_intl_and_realms() {
    let snap = get_snapshot();
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://snap.example/app").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            startup_snapshot: Some(snap),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let script = format!(
        r#"JSON.stringify((() => {{
            const names = {WAVE9_WINDOW_80_JS};
            const missing = names.filter((n) => typeof globalThis[n] !== 'function');
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const cw = f.contentWindow;
            return {{
                missing,
                winChain: Object.getPrototypeOf(Object.getPrototypeOf(window))[Symbol.toStringTag] === 'WindowProperties',
                navOk: navigator instanceof Navigator && Object.getOwnPropertyNames(navigator).length === 0,
                swOk: navigator.serviceWorker instanceof ServiceWorkerContainer,
                intlOk: Intl.DateTimeFormat().resolvedOptions().timeZone === 'America/New_York',
                childOk: cw.Window !== Window && cw.Navigator !== Navigator && cw.Screen !== Screen
                    && cw.Intl.DateTimeFormat().resolvedOptions().timeZone === 'America/New_York',
            }};
        }})())"#
    );
    let raw = rt.execute_script(&script, None).expect("snapshot eval");
    let v: Value = serde_json::from_str(&raw).expect("snapshot json");
    assert_eq!(v["missing"].as_array().unwrap().len(), 0, "{v:#}");
    assert_eq!(v["winChain"], true, "{v:#}");
    assert_eq!(v["navOk"], true, "{v:#}");
    assert_eq!(v["swOk"], true, "{v:#}");
    assert_eq!(v["intlOk"], true, "{v:#}");
    assert_eq!(v["childOk"], true, "{v:#}");
}

#[tokio::test]
async fn wave9_100_cyclic_realms_and_sw_graphs_reclaim_on_gc() {
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://gc.example/app").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );

    let alloc_js = r#"(() => {
        for (let i = 0; i < 100; i++) {
            const f = document.createElement('iframe');
            f.srcdoc = '<script>window.__buf = new Uint8Array(4096);</script>';
            document.body.appendChild(f);
            const cw = f.contentWindow;
            cw.__selfCycle = { cw, f, nav: cw.navigator, scr: cw.screen, d: new cw.Date() };
            f.__cycle = cw;
            f.remove();
        }
        return window.length;
    })()"#;

    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };

    let remaining = rt.execute_script(alloc_js, None).expect("alloc 100 realms");
    assert_eq!(remaining, "0", "all 100 detached iframes must unregister");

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
        "100 detached cyclic Wave 9 iframe realms leaked native handles (baseline={baseline}, after_gc={after_gc})"
    );
}
