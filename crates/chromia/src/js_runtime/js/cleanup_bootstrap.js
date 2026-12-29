((globalThis) => {
    const ops = Deno && Deno.core && Deno.core.ops;
    const _isWorker = typeof WorkerGlobalScope !== 'undefined' && globalThis instanceof WorkerGlobalScope;
    // -- Per-page secure-context gating (Phase 7) --------------------
    // The V8 snapshot bootstraps with is_secure_context=true so all
    // [SecureContext]-only Web Platform APIs are baked in. On insecure
    // pages (data:/http:/about:blank) we strip them here to match real
    // Chrome.
    try {
        const _ops = Deno && Deno.core && Deno.core.ops;
        const _isSecure = _ops && _ops.op_is_secure_context && _ops.op_is_secure_context();
        if (!_isSecure) {
            // Methods + globals registered as values in the snapshot.
            // Navigator getters (mediaDevices, clipboard, ...) gate
            // themselves lazily so they don't need stripping.
            try { delete globalThis.Navigator.prototype.getBattery; } catch (_e) {}
            for (const k of ['caches', 'cookieStore', 'IdleDetector', 'EyeDropper', 'WebTransport']) {
                try { delete globalThis[k]; } catch (_e) {}
            }
            // Phase 7 — also strip the constructor *interfaces* for the
            // [SecureContext] APIs. Real Chrome 147 hides these from
            // `Object.getOwnPropertyNames(window)` on insecure pages.
            // Some scripts hash the global namespace.
            // Also: ApplePaySession, SharedArrayBuffer, webkitAudioContext,
            // DedicatedWorkerGlobalScope, WorkerGlobalScope, CSSPseudoElement
            // are absent from Chrome 147's globalThis on insecure pages —
            // verified against a real browser.
            for (const k of [
                "SharedArrayBuffer", "webkitAudioContext",
                "DedicatedWorkerGlobalScope", "WorkerGlobalScope",
                "CSSPseudoElement",
                "ApplePaySession", "AuthenticatorAssertionResponse",
                "AuthenticatorAttestationResponse", "AuthenticatorResponse",
                "BatteryManager", "Bluetooth", "Cache", "CacheStorage",
                "CookieChangeEvent", "CookieStore",
                "Credential", "CredentialsContainer", "DevicePosture",
                "FederatedCredential", "FileSystemDirectoryHandle",
                "FileSystemFileHandle", "FileSystemHandle",
                "FileSystemWritableFileStream", "IdentityCredential",
                "IdentityProvider", "Keyboard", "KeyboardLayoutMap",
                "MediaDevices", "MediaDeviceInfo", "PasswordCredential", "PaymentRequest",
                "Presentation", "PresentationConnection",
                "PublicKeyCredential", "ServiceWorker",
                "ServiceWorkerContainer", "StorageManager", "SubtleCrypto",
                "CryptoKey",
                "VirtualKeyboard", "XRSession", "XRSystem",
                // Generic Sensor API — also [SecureContext]
                "Sensor", "Accelerometer", "AbsoluteOrientationSensor",
                "GravitySensor", "Gyroscope", "LinearAccelerationSensor",
                "Magnetometer", "OrientationSensor",
                "RelativeOrientationSensor",
            ]) {
                // Worker realms always expose WorkerGlobalScope/DedicatedWorkerGlobalScope
                // regardless of secure-context status (only Window hides them).
                if (_isWorker && (k === "DedicatedWorkerGlobalScope" || k === "WorkerGlobalScope")) continue;
                try { delete globalThis[k]; } catch (_e) {}
            }
            // Native WebCrypto `[SecureContext]` gating (Wave 4): strips
            // `SubtleCrypto`/`CryptoKey` and deletes `subtle`/`randomUUID`
            // from `Crypto.prototype` (exact Chrome 148 insecure surface,
            // zero JS Proxy).
            if (typeof globalThis.__bo_crypto_set_secure === 'function') {
                globalThis.__bo_crypto_set_secure(false);
            }
            // Native Cache/Storage/CookieStore `[SecureContext]` gating (Wave 6):
            // strips Cache, CacheStorage, caches, StorageManager, CookieStore,
            // CookieChangeEvent, cookieStore cleanly in Rust.
            if (typeof globalThis.__bo_storage_set_secure === 'function') {
                globalThis.__bo_storage_set_secure(false);
            }
            // Native WebGPU `[SecureContext]` gating (Wave 7): strips all 35
            // WebGPU interfaces and 5 namespace objects cleanly in Rust.
            if (typeof globalThis.__bo_gpu_set_secure === 'function') {
                globalThis.__bo_gpu_set_secure(false);
            }
        }
    } catch (_e) { /* secure-context cleanup is best-effort */ }

    // -- Profile-conditional cleanup for remaining Wave 10 JS stubs --
    // Native Wave 9 Window/Screen/Navigator/ApplePay/Permissions/Plugins/
    // Chrome/Orientation gating runs in Rust (`webidl::apply_secure_context`).
    try {
        const _hasProfile = ops && ops.op_has_stealth_profile && ops.op_has_stealth_profile();
        const _deviceClass = (_hasProfile && ops.op_get_profile_value)
            ? ops.op_get_profile_value("device_class")
            : "Desktop";
        if (_deviceClass === "MobileIOS") {
            // 1. Delete remaining Wave 10 JS-stubbed APIs declined on iOS Safari.
            const _iosDeleted = [
                "USBAlternateInterface", "USBConfiguration", "USBConnectionEvent",
                "USBDevice", "USBEndpoint", "USBInTransferResult", "USBInterface",
                "USBIsochronousInTransferPacket", "USBIsochronousInTransferResult",
                "USBIsochronousOutPacket", "USBIsochronousOutTransferResult",
                "USBOutTransferResult",
                "HIDConnectionEvent", "HIDDevice", "HIDInputReportEvent",
                "SerialPort",
                "Sensor", "Accelerometer", "AbsoluteOrientationSensor",
                "GravitySensor", "Gyroscope", "LinearAccelerationSensor",
                "Magnetometer", "OrientationSensor", "RelativeOrientationSensor",
                "SpeechRecognition", "SpeechRecognitionEvent",
                "SpeechRecognitionErrorEvent",
            ];
            for (const k of _iosDeleted) {
                try { delete globalThis[k]; } catch (_e) {}
            }

            // 2. DeviceMotionEvent.requestPermission + DeviceOrientationEvent.requestPermission
            //    iOS 13+ exposes these user-gesture statics (Android does not).
            if (globalThis.DeviceMotionEvent
                && typeof globalThis.DeviceMotionEvent.requestPermission !== "function") {
                try {
                    globalThis.DeviceMotionEvent.requestPermission =
                        function requestPermission() { return Promise.resolve("denied"); };
                } catch (_e) {}
            }
            if (globalThis.DeviceOrientationEvent
                && typeof globalThis.DeviceOrientationEvent.requestPermission !== "function") {
                try {
                    globalThis.DeviceOrientationEvent.requestPermission =
                        function requestPermission() { return Promise.resolve("denied"); };
                } catch (_e) {}
            }
        }
    } catch (_e) { /* profile-conditional cleanup is best-effort */ }

    // -- native-source masking of remaining Wave 10 JS-stubbed constructors --
    try {
        const _mask = globalThis._maskFunction;
        if (typeof _mask === 'function') {
            const _sfcNames = ['FileList'];
            for (const _e of _sfcNames) {
                try {
                    const _fn = globalThis[_e];
                    if (typeof _fn === 'function') _mask(_fn, _e);
                } catch (_e2) {}
            }
        }
    } catch (_e) { /* sfc masking is best-effort */ }

    // -- Universal prototype mask sweep ----------
    // Many scripts inspect Function.prototype.toString
    // on patched prototype methods (Headers/Request/Response, XHR,
    // Observers, Streams, Event subclasses, IDB, Range, etc.). Walk
    // every globalThis constructor that has a .prototype, mask every
    // own-function method to `function NAME() { [native code] }`.
    // Runs AFTER all bootstraps (interfaces / shared_apis / streams /
    // events / canvas / window / worker) so it covers every prototype
    // installed by them — including bootstraps that run post-snapshot.
    // Safe on real V8 natives: `_maskAsNative` is idempotent — sets the
    // Symbol(__chromia_native__) tag; if the function was already
    // native-toString-ing it stays so.
    try {
        const _mask = globalThis._maskAsNative;
        if (typeof _mask === 'function') {
            const _SKIP = new Set([Object.prototype, Function.prototype]);
            for (const _gname of Object.getOwnPropertyNames(globalThis)) {
                let _v;
                try { _v = globalThis[_gname]; } catch (_e) { continue; }
                if (typeof _v !== 'function') continue;
                const _p = _v.prototype;
                if (!_p || _SKIP.has(_p)) continue;
                const _methods = [];
                let _ns;
                try { _ns = Object.getOwnPropertyNames(_p); } catch (_e) { continue; }
                for (const _n of _ns) {
                    if (_n === 'constructor') continue;
                    let _d;
                    try { _d = Object.getOwnPropertyDescriptor(_p, _n); } catch (_e) { continue; }
                    // Collect ACCESSOR props too
                    // (get/set), not just data-value methods. _maskAsNative
                    // already masks desc.get/desc.set (stealth_bootstrap.js:94),
                    // but the sweep previously skipped accessor-only props, so
                    // ~15 injected getters/setters (Request.signal, Response.*,
                    // ReadableStream.locked, MessagePort.onmessage,
                    // URLSearchParams.size, WebSocket.*) leaked JS source under
                    // `getOwnPropertyDescriptor(proto,name).get.toString()` —
                    // a Function.toString integrity tell ~11 vendors probe.
                    if (
                        _d &&
                        (typeof _d.value === 'function' ||
                            typeof _d.get === 'function' ||
                            typeof _d.set === 'function')
                    ) {
                        _methods.push(_n);
                    }
                }
                if (_methods.length) {
                    try { _mask(_p, ..._methods); } catch (_e) {}
                }
            }
        }
    } catch (_e) { /* universal mask sweep is best-effort */ }

    const internals = [
        'Deno',
        'ops',
        '_maskFunction',
        '_maskAsNative',
        '_nativeTag',
        '__bootstrap',
        '__syncCookiesFromNet',
        '__documentReadyState',
        '__errors',
        '__bo_notify_mo',
        '__bo_bind_mo_notify',
        '__bo_crypto_set_secure',
        '__bo_storage_set_secure',
        '__bo_gpu_set_secure',
    ];

    // -- Worker Scope Isolation (Phase 8) ---------------------------
    // Real Chrome Web Workers (DedicatedWorkerGlobalScope / SharedWorkerGlobalScope)
    // have a clean namespace. They do NOT expose DOM, CSSOM, or Window-only APIs.
    if (_isWorker) {
        const _workerPurge = [
            'window', 'document', 'history', 'locationbar', 'menubar', 
            'personalbar', 'scrollbars', 'statusbar', 'toolbar', 'frames', 
            'parent', 'top', 'opener', 'frameElement', 'styleMedia', 
            'getComputedStyle', 'getSelection', 'matchMedia', 'alert', 
            'confirm', 'prompt', 'print', 'stop', 'open', 
            'focus', 'blur', 'moveBy', 'moveTo', 'resizeBy', 'resizeTo', 
            'scroll', 'scrollBy', 'scrollTo', 'webkitRequestAnimationFrame',
            'webkitCancelAnimationFrame', 'requestIdleCallback', 'cancelIdleCallback',
            // Constructors
            'Node', 'Element', 'HTMLElement', 'SVGElement', 'HTMLDocument', 'Document',
            'HTMLTemplateElement', 'HTMLIFrameElement', 'DOMStringMap', 'ShadowRoot',
            'CharacterData', 'Text', 'Comment', 'CDATASection', 'DocumentFragment', 
            'DocumentType', 'NamedNodeMap', 'Attr', 'NodeList', 'HTMLCollection', 
            'HTMLAllCollection', 'DOMTokenList', 'DOMImplementation',
            'AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection',
            'DOMParser', 'XMLSerializer', 'XPathEvaluator', 
            'XPathExpression', 'XPathResult', 'XSLTProcessor', 'MutationObserver', 
            'MutationRecord', 'WebKitMutationObserver', 'IntersectionObserver',
            'IntersectionObserverEntry', 'ResizeObserver', 'ResizeObserverEntry',
            'ResizeObserverSize', 'History', 'Location', 'Storage', 'StorageEvent',
            'PerformanceNavigationTiming', 'WebKitCSSMatrix',
            'StyleSheet', 'StyleSheetList', 'MediaQueryList', 'MediaQueryListEvent',
            'AudioBuffer', 'AudioParam', 'AudioNode', 'AudioDestinationNode',
            'GainNode', 'DynamicsCompressorNode', 'BiquadFilterNode', 'AnalyserNode',
            'AudioScheduledSourceNode', 'OscillatorNode', 'AudioBufferSourceNode',
            'BaseAudioContext', 'AudioContext', 'OfflineAudioContext',
            'OfflineAudioCompletionEvent', 'webkitAudioContext', 'webkitOfflineAudioContext',
            'SpeechSynthesis', 'SpeechSynthesisUtterance', 'SpeechSynthesisVoice',
            'SpeechSynthesisEvent', 'speechSynthesis',
            'CookieStore', 'CookieChangeEvent', 'cookieStore',
            'Screen', 'ScreenOrientation', 'VisualViewport',
            'ViewTransition', 'Highlight', 'HighlightRegistry',
            // Hardware/Media (not allowed in workers; USB/HID/Serial/PermissionStatus/RTCDataChannel/MediaSource* ARE worker-exposed in Chrome 148!)
            'Bluetooth', 'Gamepad', 'GamepadButton',
            'GamepadEvent', 'GamepadHapticActuator',
            'CanvasRenderingContext2D', 'FontFaceSetLoadEvent',
            'MediaStream', 'MediaStreamTrack', 'MediaStreamEvent', 'MediaRecorder',
            'BlobEvent', 'MediaSession', 'MediaMetadata', 'MediaDevices',
            'MediaDeviceInfo', 'InputDeviceInfo', 'TimeRanges', 'MediaError',
            'webkitMediaStream', 'webkitRTCPeerConnection',
            'RTCPeerConnection', 'RTCSessionDescription', 'RTCIceCandidate',
            'RTCPeerConnectionIceEvent', 'RTCDataChannelEvent', 'RTCTrackEvent',
            'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver', 'RTCStatsReport',
            'RTCError', 'RTCErrorEvent', 'RTCSctpTransport', 'RTCDtlsTransport',
            'RTCIceTransport', 'RTCCertificate', 'Presentation', 'PresentationRequest',
            // CSS classes (100+)
            'CSS', 'CSSStyleSheet', 'CSSRule', 'CSSStyleRule', 'CSSMediaRule', 
            'CSSImportRule', 'CSSFontFaceRule', 'CSSPageRule', 'CSSKeyframesRule', 
            'CSSKeyframeRule', 'CSSNamespaceRule', 'CSSSupportsRule', 'CSSCounterStyleRule',
            // ... and all HTML*Element subclasses
        ];
        for (const k of Object.getOwnPropertyNames(globalThis)) {
            if (k.startsWith('HTML') || k.startsWith('SVG') || k.startsWith('CSS') || _workerPurge.includes(k)) {
                try { delete globalThis[k]; } catch (_) {}
            }
        }
    }

    if (ops && ops.op_cross_origin_isolated && !ops.op_cross_origin_isolated()) {
        internals.push('SharedArrayBuffer');
    }

    // -- Warm-reuse global-namespace reset ---------------------------
    // The last retention source for a pooled `Page`: properties page
    // scripts hang straight off the global (`window.__APP_STATE = …`,
    // `window.onscroll = …`, framework singletons). `globalThis` is the
    // same object for the whole life of the `JsRuntime`, so on the warm
    // path every one of those — and everything they transitively
    // reference — survives into the next navigation. A real browser gives
    // each navigation a fresh global; this is the closest equivalent that
    // keeps the expensive bootstrap intact.
    //
    // `__markGlobalsBaseline()` snapshots the engine-owned key set;
    // `__resetPageGlobals()` deletes everything added since. Rust re-marks
    // the baseline once more after it installs the post-bootstrap
    // instrumentation (`__cookieWrites` / `__scriptErrors` / the fetch +
    // XHR wrappers), which is why those names are also allowlisted below —
    // construction paths that skip the re-mark must not lose them.
    // Note `window === globalThis` here (dom_bootstrap.js), so scrubbing
    // the global object covers both.
    // Guarded: this file is executed TWICE per page — once from
    // `BrowserJsRuntime`'s constructor (before any page script) and again
    // from `build_page_with_scripts_*` after the document's scripts have
    // run. Only the first execution may seed the baseline; re-running the
    // definitions would also reset the closure variable and throw the real
    // baseline away.
    if (typeof globalThis.__resetPageGlobals !== 'function') {
        let _globalsBaseline = null;
        let _onHandlerBaseline = null;
        const _BASELINE_ALWAYS = [
            '_chromia', '__cookieWrites', '__scriptErrors',
            '__bo_input_events', '__jsCookies',
        ];

        // `on*` handlers need value-level treatment, not just key-level.
        // `onscroll`, `onerror`, … already EXIST as own properties of the
        // global at bootstrap (default `null`), so a page that assigns
        // `window.onscroll = fn` mutates a baseline key rather than adding
        // one — the key-set diff below cannot see it, and the closure (plus
        // everything it captures) survives the navigation.
        //
        // Blanket-nulling them is wrong: the engine itself installs
        // `window.onerror` as its script-error instrumentation, once, and
        // does NOT re-install it on the warm path. So snapshot the values
        // at baseline and RESTORE them, which nulls page assignments while
        // preserving the engine's.
        const _snapshotOnHandlers = (target) => {
            const m = new Map();
            if (!target) return m;
            let names;
            try { names = Object.getOwnPropertyNames(target); } catch (_e) { return m; }
            for (const k of names) {
                if (!k.startsWith('on')) continue;
                try { m.set(k, target[k]); } catch (_e) {}
            }
            return m;
        };
        const _restoreOnHandlers = (target, baseline) => {
            if (!target || !baseline) return;
            let names;
            try { names = Object.getOwnPropertyNames(target); } catch (_e) { return; }
            for (const k of names) {
                if (!k.startsWith('on')) continue;
                try {
                    if (typeof target[k] !== 'function') continue;
                    const orig = baseline.get(k);
                    // Already the engine's own handler ⇒ leave it alone.
                    if (orig === target[k]) continue;
                    target[k] = (typeof orig === 'function') ? orig : null;
                } catch (_e) {}
            }
        };

        Object.defineProperty(globalThis, '__markGlobalsBaseline', {
            value: function __markGlobalsBaseline() {
                const seen = new Set(_BASELINE_ALWAYS);
                for (const k of Object.getOwnPropertyNames(globalThis)) seen.add(k);
                for (const s of Object.getOwnPropertySymbols(globalThis)) seen.add(s);
                _globalsBaseline = seen;
                // `document` is a singleton that survives `replace_dom`, so
                // `document.onclick = fn` persists exactly like the window
                // case and needs the same treatment.
                _onHandlerBaseline = {
                    global: _snapshotOnHandlers(globalThis),
                    document: _snapshotOnHandlers(globalThis.document),
                };
            },
            writable: true, configurable: true, enumerable: false,
        });
        Object.defineProperty(globalThis, '__resetPageGlobals', {
            value: function __resetPageGlobals() {
                // No baseline ⇒ nothing to compare against; deleting on a
                // guess would strip the engine's own globals.
                if (!_globalsBaseline) return 0;
                let removed = 0;
                const keys = Object.getOwnPropertyNames(globalThis)
                    .concat(Object.getOwnPropertySymbols(globalThis));
                for (const k of keys) {
                    if (_globalsBaseline.has(k)) continue;
                    // Best-effort: a page can install a non-configurable
                    // property, and `delete` cannot remove those.
                    try { if (delete globalThis[k]) removed++; } catch (_e) {}
                }
                if (_onHandlerBaseline) {
                    _restoreOnHandlers(globalThis, _onHandlerBaseline.global);
                    _restoreOnHandlers(globalThis.document, _onHandlerBaseline.document);
                }
                return removed;
            },
            writable: true, configurable: true, enumerable: false,
        });
        // Seed the baseline on this first execution: it runs as the last
        // bootstrap, before anything page-authored, so the global namespace
        // is exactly the engine's. Rust re-marks once more after installing
        // the post-bootstrap instrumentation. The `internals` purge below
        // only ever REMOVES keys, so marking before it is safe.
        globalThis.__markGlobalsBaseline();
    }

    for (const name of internals) {
        [globalThis, globalThis.window].forEach(obj => {
            if (!obj || !(name in obj)) return;
            try {
                const success = delete obj[name];
                if (!success) {
                    Object.defineProperty(obj, name, { enumerable: false, configurable: true });
                }
            } catch (e) {
                try {
                    Object.defineProperty(obj, name, { enumerable: false, configurable: true });
                } catch (e2) {}
            }
        });
    }

})(globalThis);
