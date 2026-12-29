//! Wave 9 Slice B comprehensive tests (`webidl::navigator`, 47 interfaces `454..=500`):
//! - All 47 native `[native code]` constructors, exact Chrome 148 inheritance
//!   (`Keyboard -> Object`, `NavigatorManagedData -> EventTarget`, etc.),
//!   illegal constructors, signature brand checks, and Worker vs Window split
//! - `Navigator` zero own properties, `window.navigator` & `webdriver` descriptors
//! - 3-layer `NavigatorUAData` parity (Window + Worker + `stealth::ua_ch`)
//! - Live `PluginArray`/`Plugin`/`MimeTypeArray`/`MimeType` interceptors & slicing
//! - `Permissions` (Chrome + Safari allowlist + insecure gating), `Geolocation*`,
//!   `Clipboard`, non-headless `BatteryManager`, quantized `NetworkInformation`, EME
//! - WebAuthn/FedCM (`PublicKeyCredential`, `CredentialsContainer`, `Identity*`),
//!   `KeyboardLayoutMap`, `LockManager`/`Lock`, `WakeLock*`, `sendBeacon`
//! - `[SecureContext]` hide/restore round-trip, Firefox/Gecko & MobileIOS gating,
//!   child iframe realm distinctness, warm-reuse reset, and 100-graph cyclic GC.

use chromia::dom::Dom;
use chromia::js_runtime::extensions::canvas_ext::{canvas_extension, CanvasState};
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::crypto_ext::crypto_extension;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::fetch_ext::{fetch_extension, FetchState};
use chromia::js_runtime::extensions::layout_ext::layout_extension;
use chromia::js_runtime::extensions::nav_ext::{nav_extension, NavSignal};
use chromia::js_runtime::extensions::perf_ext::{perf_extension, PerfState};
use chromia::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use chromia::js_runtime::extensions::timer_ext::{timer_extension, TimerState};
use chromia::js_runtime::extensions::webgl_ext::{webgl_extension, WebGLState};
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::ua_ch::{chrome_brand_version_lists, resolve_chrome_versions};
use chromia::stealth::{presets, DeviceClass, StealthProfile};
use deno_core::{v8, JsRuntime, RuntimeOptions};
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
            perf_extension::init(),
            nav_extension::init(),
        ],
        ..Default::default()
    });
    let dom_state = DomState::new(Dom::new())
        .with_base_url(url::Url::parse("https://example.test/app/index.html").unwrap());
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
        webidl::navigator::install(scope, is_worker);
    }
    rt
}

fn eval_json(rt: &mut JsRuntime, script: &str) -> Value {
    let wrapped = format!("JSON.stringify((() => {{ {script} }})())");
    let global = rt.execute_script("<test>", wrapped).expect("eval script");
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, global);
    let s = local
        .to_string(scope)
        .expect("json string")
        .to_rust_string_lossy(scope);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON {s:?}: {e}"))
}

async fn eval_async_json(rt: &mut JsRuntime, body: &str) -> Value {
    let wrapped = format!(
        "globalThis.__res = null; globalThis.__err = null; \
         (async () => {{ {body} }})().then( \
           v => {{ globalThis.__res = JSON.stringify(v); }}, \
           e => {{ globalThis.__err = String(e && e.stack ? e.stack : e); }} \
         );"
    );
    rt.execute_script("<async>", wrapped).expect("kick async");
    let _ = rt
        .run_event_loop(deno_core::PollEventLoopOptions::default())
        .await;
    let err = eval_json(rt, "return globalThis.__err;");
    assert!(err.is_null(), "async test threw: {err}");
    let raw = eval_json(rt, "return globalThis.__res;");
    let s = raw.as_str().expect("async __res string");
    serde_json::from_str(s).unwrap_or_else(|e| panic!("invalid async JSON {s:?}: {e}"))
}

#[tokio::test]
async fn all_47_interfaces_native_inheritance_and_worker_split() {
    let mut win = make_runtime(Some(presets::chrome_160_windows()), false, true);
    let v = eval_json(
        &mut win,
        r#"
        const winExpected = [
            'Navigator', 'NavigatorUAData', 'PluginArray', 'Plugin', 'MimeTypeArray', 'MimeType',
            'Permissions', 'PermissionStatus', 'Geolocation', 'GeolocationPosition',
            'GeolocationCoordinates', 'GeolocationPositionError', 'Clipboard', 'BatteryManager',
            'NetworkInformation', 'UserActivation', 'LockManager', 'Lock', 'WakeLock',
            'WakeLockSentinel', 'Credential', 'CredentialsContainer', 'PublicKeyCredential',
            'AuthenticatorResponse', 'AuthenticatorAttestationResponse',
            'AuthenticatorAssertionResponse', 'IdentityCredential', 'IdentityProvider',
            'Keyboard', 'KeyboardLayoutMap', 'VirtualKeyboard', 'DevicePosture',
            'WindowControlsOverlay', 'Scheduling', 'NavigatorManagedData', 'Ink',
            'NavigatorLogin', 'Bluetooth', 'USB', 'HID', 'Serial', 'XRSystem', 'Gamepad',
            'MediaKeySystemAccess', 'MediaKeys', 'MediaKeySession'
        ];
        const missing = winExpected.filter(n => typeof globalThis[n] !== 'function');
        const nonNative = winExpected.filter(n => !Function.prototype.toString.call(globalThis[n]).includes('[native code]'));
        const constructable = winExpected.filter(n => {
            try { new globalThis[n](); return true; } catch (e) { return !e.message.includes('Illegal constructor'); }
        });
        const etChildren = [
            'PermissionStatus', 'Clipboard', 'BatteryManager', 'NetworkInformation',
            'WakeLockSentinel', 'VirtualKeyboard', 'DevicePosture', 'WindowControlsOverlay',
            'NavigatorManagedData', 'Bluetooth', 'USB', 'HID', 'Serial', 'XRSystem',
            'MediaKeySession'
        ];
        const badEt = etChildren.filter(n => Object.getPrototypeOf(globalThis[n].prototype) !== EventTarget.prototype);
        const kbParent = Object.getPrototypeOf(Keyboard.prototype) === Object.prototype;
        const pkcParent = Object.getPrototypeOf(PublicKeyCredential.prototype) === Credential.prototype;
        const idcParent = Object.getPrototypeOf(IdentityCredential.prototype) === Credential.prototype;
        const attParent = Object.getPrototypeOf(AuthenticatorAttestationResponse.prototype) === AuthenticatorResponse.prototype;
        const assParent = Object.getPrototypeOf(AuthenticatorAssertionResponse.prototype) === AuthenticatorResponse.prototype;
        const navOwn = Object.getOwnPropertyNames(navigator);
        const navDesc = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
        const wdDesc = Object.getOwnPropertyDescriptor(Navigator.prototype, 'webdriver');
        let brandThrew = false;
        try { Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent').get.call({}); }
        catch (e) { brandThrew = e instanceof TypeError; }
        return {
            count: winExpected.length,
            missing, nonNative, constructable, badEt,
            hasWorkerNav: 'WorkerNavigator' in globalThis,
            kbParent, pkcParent, idcParent, attParent, assParent,
            navOwnLen: navOwn.length,
            navSame: navigator === navigator,
            navDescOk: !!navDesc && typeof navDesc.get === 'function' && navDesc.enumerable && navDesc.configurable,
            wdDescOk: !!wdDesc && typeof wdDesc.get === 'function' && wdDesc.enumerable && wdDesc.configurable && navigator.webdriver === false,
            brandThrew,
            storageOk: navigator.storage instanceof StorageManager,
            gpuOk: navigator.gpu instanceof GPU,
            mdOk: navigator.mediaDevices instanceof MediaDevices,
            msOk: navigator.mediaSession instanceof MediaSession,
            mcOk: navigator.mediaCapabilities instanceof MediaCapabilities,
        };
        "#,
    );
    assert_eq!(v["count"], 46);
    assert_eq!(v["missing"], serde_json::json!([]));
    assert_eq!(v["nonNative"], serde_json::json!([]));
    assert_eq!(v["constructable"], serde_json::json!([]));
    assert_eq!(v["badEt"], serde_json::json!([]));
    assert_eq!(v["hasWorkerNav"], false);
    assert_eq!(v["kbParent"], true);
    assert_eq!(v["pkcParent"], true);
    assert_eq!(v["idcParent"], true);
    assert_eq!(v["attParent"], true);
    assert_eq!(v["assParent"], true);
    assert_eq!(v["navOwnLen"], 0);
    assert_eq!(v["navSame"], true);
    assert_eq!(v["navDescOk"], true);
    assert_eq!(v["wdDescOk"], true);
    assert_eq!(v["brandThrew"], true);
    assert_eq!(v["storageOk"], true);
    assert_eq!(v["gpuOk"], true);
    assert_eq!(v["mdOk"], true);
    assert_eq!(v["msOk"], true);
    assert_eq!(v["mcOk"], true);
    drop(win);

    // Worker realm exposure (11 interfaces exposed; Navigator & Window-only absent)
    let mut wrk = make_runtime(Some(presets::chrome_160_windows()), true, true);
    let w = eval_json(
        &mut wrk,
        r#"
        const expected = [
            'WorkerNavigator', 'NavigatorUAData', 'Permissions', 'PermissionStatus',
            'NetworkInformation', 'UserActivation', 'LockManager', 'Lock', 'USB', 'HID', 'Serial'
        ];
        const forbidden = [
            'Navigator', 'PluginArray', 'Plugin', 'MimeTypeArray', 'MimeType', 'Geolocation',
            'Clipboard', 'BatteryManager', 'WakeLock', 'Credential', 'PublicKeyCredential',
            'Keyboard', 'KeyboardLayoutMap', 'Bluetooth', 'XRSystem', 'Gamepad',
            'MediaKeySystemAccess', 'MediaKeys', 'MediaKeySession'
        ];
        return {
            missing: expected.filter(n => typeof globalThis[n] !== 'function'),
            leaked: forbidden.filter(n => n in globalThis),
            isWrkNav: navigator instanceof WorkerNavigator,
            uaOk: navigator.userAgentData instanceof NavigatorUAData,
            permOk: navigator.permissions instanceof Permissions,
            locksOk: navigator.locks instanceof LockManager,
            storageOk: navigator.storage instanceof StorageManager,
            gpuOk: navigator.gpu instanceof GPU,
            mcOk: navigator.mediaCapabilities instanceof MediaCapabilities,
            navOwnLen: Object.getOwnPropertyNames(navigator).length,
        };
        "#,
    );
    assert_eq!(w["missing"], serde_json::json!([]));
    assert_eq!(w["leaked"], serde_json::json!([]));
    assert_eq!(w["isWrkNav"], true);
    assert_eq!(w["uaOk"], true);
    assert_eq!(w["permOk"], true);
    assert_eq!(w["locksOk"], true);
    assert_eq!(w["storageOk"], true);
    assert_eq!(w["gpuOk"], true);
    assert_eq!(w["mcOk"], true);
    assert_eq!(w["navOwnLen"], 0);
}

#[tokio::test]
async fn uadata_three_layer_parity_window_worker_and_sequence_validation() {
    let profile = presets::chrome_160_macos();
    let (major, full) =
        resolve_chrome_versions(&profile.browser_version, &profile.user_agent, false);
    let (exp_brands, exp_full) = chrome_brand_version_lists(major, &full);

    let script = r#"
        const uad = navigator.userAgentData;
        const hi = await uad.getHighEntropyValues([
            'architecture', 'bitness', 'platformVersion', 'uaFullVersion',
            'fullVersionList', 'formFactors', 'model', 'wow64'
        ]);
        let strRej = null;
        try { await uad.getHighEntropyValues('not-an-array'); } catch (e) { strRej = e.name; }
        let throwRej = null;
        try {
            await uad.getHighEntropyValues({ [Symbol.iterator]() { throw new RangeError('boom'); } });
        } catch (e) { throwRej = e.name; }
        let brandRej = null;
        try { await NavigatorUAData.prototype.getHighEntropyValues.call({}, ['architecture']); }
        catch (e) { brandRej = e.name; }
        return {
            brands: uad.brands,
            brandsFrozen: Object.isFrozen(uad.brands) && Object.isFrozen(uad.brands[0]),
            platform: uad.platform,
            mobile: uad.mobile,
            toJson: uad.toJSON(),
            hi,
            strRej, throwRej, brandRej,
        };
    "#;
    let wv = {
        let mut win = make_runtime(Some(profile.clone()), false, true);
        eval_async_json(&mut win, script).await
    };
    let kv = {
        let mut wrk = make_runtime(Some(profile), true, true);
        eval_async_json(&mut wrk, script).await
    };

    assert_eq!(wv["brands"], serde_json::to_value(&exp_brands).unwrap());
    assert_eq!(
        wv["hi"]["fullVersionList"],
        serde_json::to_value(&exp_full).unwrap()
    );
    assert_eq!(wv["brandsFrozen"], true);
    assert_eq!(wv["platform"], "macOS");
    assert_eq!(wv["mobile"], false);
    assert_eq!(wv["hi"]["architecture"], "arm");
    assert_eq!(wv["hi"]["bitness"], "64");
    assert_eq!(wv["hi"]["uaFullVersion"], full);
    assert_eq!(wv["strRej"], "TypeError");
    assert_eq!(wv["throwRej"], "RangeError");
    assert_eq!(wv["brandRej"], "TypeError");
    // Exact byte-for-byte parity between Window and Worker NavigatorUAData!
    assert_eq!(wv["brands"], kv["brands"]);
    assert_eq!(wv["hi"]["fullVersionList"], kv["hi"]["fullVersionList"]);
    assert_eq!(wv["platform"], kv["platform"]);
}

#[tokio::test]
async fn plugins_mimetypes_live_slicing_and_interceptors() {
    let mut profile = presets::chrome_160_windows();
    profile.plugins_count = 3;
    profile.mime_types_count = 1;
    let mut rt = make_runtime(Some(profile), false, true);
    let v = eval_json(
        &mut rt,
        r#"
        const ps = navigator.plugins;
        const ms = navigator.mimeTypes;
        return {
            pLen: ps.length,
            mLen: ms.length,
            pSame: ps === navigator.plugins,
            mSame: ms === navigator.mimeTypes,
            itemEq: ps.item(0) === ps[0],
            namedEq: ps.namedItem('PDF Viewer') === ps[0],
            propEq: ps['Chrome PDF Viewer'] === ps[1],
            oobUndef: ps[3] === undefined,
            oobItemNull: ps.item(3) === null,
            iterNames: [...ps].map(p => p.name),
            mimeType0: ms[0].type,
            mimeEnabled: ms[0].enabledPlugin === ps[0],
            pluginMime0: ps[0][0] === ms[0],
            pluginNamedMime: ps[0]['application/pdf'] === ms[0],
            pluginIter: [...ps[0]].map(m => m.type),
            pInstance: ps instanceof PluginArray && ps[0] instanceof Plugin,
            mInstance: ms instanceof MimeTypeArray && ms[0] instanceof MimeType,
        };
        "#,
    );
    assert_eq!(v["pLen"], 3);
    assert_eq!(v["mLen"], 1);
    assert_eq!(v["pSame"], true);
    assert_eq!(v["mSame"], true);
    assert_eq!(v["itemEq"], true);
    assert_eq!(v["namedEq"], true);
    assert_eq!(v["propEq"], true);
    assert_eq!(v["oobUndef"], true);
    assert_eq!(v["oobItemNull"], true);
    assert_eq!(
        v["iterNames"],
        serde_json::json!(["PDF Viewer", "Chrome PDF Viewer", "Chromium PDF Viewer"])
    );
    assert_eq!(v["mimeType0"], "application/pdf");
    assert_eq!(v["mimeEnabled"], true);
    assert_eq!(v["pluginMime0"], true);
    assert_eq!(v["pluginNamedMime"], true);
    assert_eq!(v["pluginIter"], serde_json::json!(["application/pdf"]));
    assert_eq!(v["pInstance"], true);
    assert_eq!(v["mInstance"], true);
}

#[tokio::test]
async fn permissions_geo_clipboard_battery_network_eme_credentials_keyboard_locks_beacon() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true);
    let v = eval_async_json(
        &mut rt,
        r#"
        const pGeo = await navigator.permissions.query({ name: 'geolocation' });
        const pPs = await navigator.permissions.query({ name: 'persistent-storage' });
        let pBad = null;
        try { await navigator.permissions.query({ name: 'bogus-perm' }); } catch (e) { pBad = e.name; }
        let pBrand = null;
        try { await Permissions.prototype.query.call({}, { name: 'geolocation' }); } catch (e) { pBrand = e.name; }

        const geoErr = await new Promise(resolve => {
            navigator.geolocation.getCurrentPosition(() => resolve(null), e => resolve({
                isErr: e instanceof GeolocationPositionError,
                code: e.code,
                deniedConst: GeolocationPositionError.PERMISSION_DENIED,
            }));
        });

        await navigator.clipboard.writeText('chromia-clip');
        const clipRead = await navigator.clipboard.readText();

        const bat = await navigator.getBattery();
        const bat2 = await navigator.getBattery();
        const notHeadlessBat = !(bat.level === 1 && bat.charging === true && bat.chargingTime === 0 && bat.dischargingTime === Infinity);

        const net = navigator.connection;
        const rttQuantized = net.rtt % 25 === 0;
        const dlQuantized = Math.abs(Math.round(net.downlink * 40) / 40 - net.downlink) < 1e-9;

        const access = await navigator.requestMediaKeySystemAccess('com.widevine.alpha', [{ initDataTypes: ['cenc'] }]);
        const mk = await access.createMediaKeys();
        const sess = mk.createSession();
        let emeBad = null;
        try { await navigator.requestMediaKeySystemAccess('com.invalid.drm', [{}]); } catch (e) { emeBad = e.name; }

        const uvpa = await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
        const caps = await PublicKeyCredential.getClientCapabilities();
        let ccNoArg = null;
        try { await navigator.credentials.create(); } catch (e) { ccNoArg = e.name; }
        let ccPk = null;
        try { await navigator.credentials.create({ publicKey: {} }); } catch (e) { ccPk = e.name; }
        let ccFed = null;
        try { await navigator.credentials.get({ identity: {} }); } catch (e) { ccFed = e.name; }
        let idpErr = null;
        try { await IdentityProvider.getUserInfo({}); } catch (e) { idpErr = e.name; }

        const klm = await navigator.keyboard.getLayoutMap();
        const lockRes = await navigator.locks.request('res1', { mode: 'shared' }, lock => `${lock.name}:${lock.mode}:${lock instanceof Lock}`);
        const wls = await navigator.wakeLock.request('screen');
        const wlsBefore = wls.released;
        await wls.release();

        // Intercept fetch to verify sendBeacon resolves relative & empty URLs cleanly
        const beacons = [];
        globalThis.fetch = (url, init) => { beacons.push({ url, method: init.method, keepalive: init.keepalive, body: init.body }); return Promise.resolve(); };
        const b1 = navigator.sendBeacon('/collect', 'payload1');
        const b2 = navigator.sendBeacon('', 'payload2');
        await Promise.resolve();

        return {
            pGeoState: pGeo.state, pGeoName: pGeo.name, pGeoEt: pGeo instanceof EventTarget,
            pPsState: pPs.state, pBad, pBrand,
            geoErr, clipRead,
            batSame: bat === bat2, batEt: bat instanceof BatteryManager && bat instanceof EventTarget,
            batLevelOk: bat.level >= 0.20 && bat.level <= 0.95, notHeadlessBat,
            rttQuantized, dlQuantized, netEt: net instanceof EventTarget,
            emeOk: access instanceof MediaKeySystemAccess && access.keySystem === 'com.widevine.alpha'
                && mk instanceof MediaKeys && sess instanceof MediaKeySession && sess instanceof EventTarget,
            emeBad,
            uvpa, capsOk: typeof caps.userVerifyingPlatformAuthenticator === 'boolean' && caps.hybridTransport === true,
            ccNoArg, ccPk, ccFed, idpErr,
            klmOk: klm instanceof KeyboardLayoutMap && klm.size === 75 && klm.get('KeyA') === 'a' && klm.has('Space') && [...klm].length === 75,
            lockRes, wlsBefore, wlsAfter: wls.released, wlsEt: wls instanceof EventTarget,
            b1, b2, beacons,
        };
        "#,
    )
    .await;

    assert_eq!(v["pGeoState"], "prompt");
    assert_eq!(v["pGeoName"], "geolocation");
    assert_eq!(v["pGeoEt"], true);
    assert_eq!(v["pPsState"], "granted");
    assert_eq!(v["pBad"], "TypeError");
    assert_eq!(v["pBrand"], "TypeError");
    assert_eq!(v["geoErr"]["isErr"], true);
    assert_eq!(v["geoErr"]["code"], 1);
    assert_eq!(v["geoErr"]["deniedConst"], 1);
    assert_eq!(v["clipRead"], "chromia-clip");
    assert_eq!(v["batSame"], true);
    assert_eq!(v["batEt"], true);
    assert_eq!(v["batLevelOk"], true);
    assert_eq!(v["notHeadlessBat"], true);
    assert_eq!(v["rttQuantized"], true);
    assert_eq!(v["dlQuantized"], true);
    assert_eq!(v["netEt"], true);
    assert_eq!(v["emeOk"], true);
    assert_eq!(v["emeBad"], "NotSupportedError");
    assert_eq!(v["uvpa"], true);
    assert_eq!(v["capsOk"], true);
    assert_eq!(v["ccNoArg"], "TypeError");
    assert_eq!(v["ccPk"], "NotAllowedError");
    assert_eq!(v["ccFed"], "NotAllowedError");
    assert_eq!(v["idpErr"], "NotAllowedError");
    assert_eq!(v["klmOk"], true);
    assert_eq!(v["lockRes"], "res1:shared:true");
    assert_eq!(v["wlsBefore"], false);
    assert_eq!(v["wlsAfter"], true);
    assert_eq!(v["wlsEt"], true);
    assert_eq!(v["b1"], true);
    assert_eq!(v["b2"], true);
    assert_eq!(v["beacons"][0]["url"], "https://example.test/collect");
    assert_eq!(v["beacons"][0]["method"], "POST");
    assert_eq!(v["beacons"][0]["keepalive"], true);
    assert_eq!(
        v["beacons"][1]["url"],
        "https://example.test/app/index.html"
    );
}

#[tokio::test]
async fn secure_context_roundtrip_firefox_and_mobile_ios_gating() {
    // 1. Insecure Window -> toggle to Secure -> verify full restoration & signature checks
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, false);
    let insec = eval_async_json(
        &mut rt,
        r#"
        const pGeo = await navigator.permissions.query({ name: 'geolocation' });
        return {
            geoDenied: pGeo.state === 'denied',
            scGlobalsHidden: ['Clipboard', 'BatteryManager', 'LockManager', 'Credential',
                'PublicKeyCredential', 'Keyboard', 'USB', 'HID', 'Serial', 'XRSystem',
                'MediaKeySystemAccess'].every(k => !(k in globalThis)),
            insecGlobalsPresent: ['Navigator', 'NavigatorUAData', 'PluginArray', 'Permissions',
                'Geolocation', 'NetworkInformation', 'UserActivation', 'Scheduling', 'Ink',
                'Gamepad'].every(k => typeof globalThis[k] === 'function'),
            scPropsHidden: ['clipboard', 'credentials', 'keyboard', 'locks', 'getBattery',
                'userAgentData', 'deviceMemory', 'storage', 'gpu', 'mediaDevices',
                'requestMediaKeySystemAccess'].every(k => !(k in navigator)),
        };
        "#,
    )
    .await;
    assert_eq!(insec["geoDenied"], true);
    assert_eq!(insec["scGlobalsHidden"], true);
    assert_eq!(insec["insecGlobalsPresent"], true);
    assert_eq!(insec["scPropsHidden"], true);

    {
        rt.op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = true;
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::apply_secure_context(scope, true);
    }
    let restored = eval_json(
        &mut rt,
        r#"
        let sigThrew = false;
        try { Object.getOwnPropertyDescriptor(Navigator.prototype, 'clipboard').get.call({}); }
        catch (e) { sigThrew = e instanceof TypeError; }
        return {
            clipOk: navigator.clipboard instanceof Clipboard,
            uadOk: navigator.userAgentData instanceof NavigatorUAData,
            dmOk: navigator.deviceMemory <= 8 && navigator.deviceMemory > 0,
            batFn: typeof navigator.getBattery === 'function',
            sigThrew,
        };
        "#,
    );
    assert_eq!(restored["clipOk"], true);
    assert_eq!(restored["uadOk"], true);
    assert_eq!(restored["dmOk"], true);
    assert_eq!(restored["batFn"], true);
    assert_eq!(restored["sigThrew"], true);
    drop(rt);

    // 2. Firefox / Gecko profile coherence
    let mut ff = make_runtime(Some(presets::firefox_135_macos()), false, true);
    let fv = eval_json(
        &mut ff,
        r#"
        return {
            vendor: navigator.vendor,
            productSub: navigator.productSub,
            oscpu: navigator.oscpu,
            buildID: navigator.buildID,
            noUad: !('userAgentData' in navigator) && !('NavigatorUAData' in globalThis),
            noDm: !('deviceMemory' in navigator),
            noConn: !('connection' in navigator) && !('NetworkInformation' in globalThis),
            noMc: !('mediaCapabilities' in navigator),
        };
        "#,
    );
    assert_eq!(fv["vendor"], "");
    assert_eq!(fv["productSub"], "20100101");
    assert!(fv["oscpu"].as_str().unwrap().contains("Mac OS X"));
    assert_eq!(fv["buildID"], "20181001000000");
    assert_eq!(fv["noUad"], true);
    assert_eq!(fv["noDm"], true);
    assert_eq!(fv["noConn"], true);
    assert_eq!(fv["noMc"], true);
    drop(ff);

    // 3. MobileIOS Safari profile coherence & permission allowlist
    let mut ios_profile = presets::chrome_160_macos();
    ios_profile.device_class = DeviceClass::MobileIOS;
    let mut ios = make_runtime(Some(ios_profile), false, true);
    let iv = eval_async_json(
        &mut ios,
        r#"
        const pOk = await navigator.permissions.query({ name: 'geolocation' });
        let midiRej = null;
        try { await navigator.permissions.query({ name: 'midi' }); } catch (e) { midiRej = e.name; }
        return {
            pluginsLen: navigator.plugins.length,
            mimesLen: navigator.mimeTypes.length,
            pdf: navigator.pdfViewerEnabled,
            pOkState: pOk.state,
            midiRej,
            declinedGlobals: ['Bluetooth', 'USB', 'HID', 'Serial', 'NetworkInformation',
                'BatteryManager', 'UserActivation', 'Scheduling', 'NavigatorUAData'].every(k => !(k in globalThis)),
            declinedProps: ['bluetooth', 'usb', 'hid', 'serial', 'getBattery', 'connection',
                'userAgentData', 'deviceMemory', 'userActivation', 'scheduling',
                'getInstalledRelatedApps', 'gpu'].every(k => !(k in navigator)),
        };
        "#,
    )
    .await;
    assert_eq!(iv["pluginsLen"], 0);
    assert_eq!(iv["mimesLen"], 0);
    assert_eq!(iv["pdf"], false);
    assert_eq!(iv["pOkState"], "prompt");
    assert_eq!(iv["midiRej"], "TypeError");
    assert_eq!(iv["declinedGlobals"], true);
    assert_eq!(iv["declinedProps"], true);
}

#[tokio::test]
async fn child_iframe_realm_warm_reuse_and_cyclic_gc_reclamation() {
    let mut rt = make_runtime(Some(presets::chrome_160_windows()), false, true);

    // 1. Child iframe realm isolation
    let _child_ctx = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        let (child_ctx, child_win_global) = create_child_realm(scope).expect("child realm");
        let child_win = v8::Local::new(scope, &child_win_global);
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "__child").unwrap();
        let _ = global.set(scope, key.into(), child_win.into());
        child_ctx
    };
    let realm = eval_json(
        &mut rt,
        r#"
        const cw = globalThis.__child;
        return {
            diffNav: cw.navigator !== navigator,
            diffCtor: cw.Navigator !== Navigator,
            childInst: cw.navigator instanceof cw.Navigator,
            crossFalse: !(cw.navigator instanceof Navigator),
            diffPlugins: cw.navigator.plugins !== navigator.plugins,
            sameUa: cw.navigator.userAgent === navigator.userAgent,
        };
        "#,
    );
    assert_eq!(realm["diffNav"], true);
    assert_eq!(realm["diffCtor"], true);
    assert_eq!(realm["childInst"], true);
    assert_eq!(realm["crossFalse"], true);
    assert_eq!(realm["diffPlugins"], true);
    assert_eq!(realm["sameUa"], true);

    // 2. Warm reuse reset (including automatic HTTP <-> HTTPS [SecureContext] re-sync)
    let _ = eval_async_json(
        &mut rt,
        r#"
        await navigator.clipboard.writeText('stale');
        globalThis.__prevPerms = navigator.permissions;
        return true;
        "#,
    )
    .await;
    {
        rt.op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = false;
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::navigator::reset_for_reuse(scope);
    }
    let after_insec = eval_json(
        &mut rt,
        "return { noClip: !('clipboard' in navigator) && !('Clipboard' in globalThis), \
         freshPerms: navigator.permissions !== globalThis.__prevPerms };",
    );
    assert_eq!(after_insec["noClip"], true);
    assert_eq!(after_insec["freshPerms"], true);
    {
        rt.op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = true;
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::navigator::reset_for_reuse(scope);
    }
    let after_reset = eval_async_json(
        &mut rt,
        r#"
        const clip = await navigator.clipboard.readText();
        return {
            clipEmpty: clip === '',
            clipRestored: navigator.clipboard instanceof Clipboard,
            sameAfter: navigator.permissions === navigator.permissions,
        };
        "#,
    )
    .await;
    assert_eq!(after_reset["clipEmpty"], true);
    assert_eq!(after_reset["clipRestored"], true);
    assert_eq!(after_reset["sameAfter"], true);

    // 3. Round 1 async coercion, throwing getter & LockOptions edge cases
    let r1 = eval_async_json(
        &mut rt,
        r#"
        const runAsync = async fn => {
            const p = fn();
            if (!(p instanceof Promise)) return { err: 'NOT_PROMISE' };
            try { return { ok: await p }; } catch (e) { return { err: e.name }; }
        };
        const pSym = await runAsync(() => navigator.permissions.query({ name: Symbol() }));
        const pThrow = await runAsync(() => navigator.permissions.query({
            name: { toString() { throw new RangeError('boom'); } }
        }));
        const pUndef = await runAsync(() => navigator.permissions.query({}));
        const pStrObj = await navigator.permissions.query({
            name: { toString() { return 'notifications'; } }
        });
        const lockPrim = await runAsync(() => navigator.locks.request('a', 123, () => 'x'));
        const lockNull = await navigator.locks.request('a', null, l => l.mode);
        const badCfgs = [];
        Object.defineProperty(badCfgs, 0, { get() { throw new RangeError('cfg0'); } });
        const emeIdx0 = await runAsync(() => navigator.requestMediaKeySystemAccess('org.w3.clearkey', badCfgs));
        const cfgObj = {};
        let getterCalls = 0;
        Object.defineProperty(cfgObj, 'a', { enumerable: true, get() { getterCalls++; throw new RangeError('a'); } });
        Object.defineProperty(cfgObj, 'b', { enumerable: true, get() { getterCalls++; return 2; } });
        const acc = await navigator.requestMediaKeySystemAccess('org.w3.clearkey', [cfgObj]);
        let cfgErr = null;
        try { acc.getConfiguration(); } catch (e) { cfgErr = e.name; }
        return {
            pSym, pThrow, pUndef, pStrName: pStrObj.name, pStrState: pStrObj.state,
            lockPrim, lockNull, emeIdx0, cfgErr, getterCalls,
        };
        "#,
    )
    .await;
    assert_eq!(r1["pSym"]["err"], "TypeError");
    assert_eq!(r1["pThrow"]["err"], "RangeError");
    assert_eq!(r1["pUndef"]["err"], "TypeError");
    assert_eq!(r1["pStrName"], "notifications");
    assert_eq!(r1["pStrState"], "prompt");
    assert_eq!(r1["lockPrim"]["err"], "TypeError");
    assert_eq!(r1["lockNull"], "exclusive");
    assert_eq!(r1["emeIdx0"]["err"], "RangeError");
    assert_eq!(r1["cfgErr"], "RangeError");
    assert_eq!(r1["getterCalls"], 1);

    // 4. 100-graph cyclic GC reclamation
    let baseline = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let _ = eval_async_json(
        &mut rt,
        r#"
        for (let i = 0; i < 100; i++) {
            const ps = await navigator.permissions.query({ name: 'geolocation' });
            const klm = await navigator.keyboard.getLayoutMap();
            const wls = await navigator.wakeLock.request('screen');
            const fn = () => [ps, klm, wls];
            ps.onchange = fn;
            wls.onrelease = fn;
            ps.addEventListener('change', fn);
        }
        return true;
        "#,
    )
    .await;
    {
        let ctx = rt.main_context();
        let iso = rt.v8_isolate();
        for _ in 0..5 {
            iso.low_memory_notification();
        }
        v8::scope_with_context!(scope, iso, &ctx);
        let after_gc = WebIdlStore::live_count(scope);
        assert!(
            after_gc <= baseline + 20,
            "cyclic GC leak: baseline={baseline}, after_gc={after_gc}"
        );
    }
}
