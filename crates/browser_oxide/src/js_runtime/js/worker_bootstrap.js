// worker_bootstrap.js — runs inside a dedicated Worker V8 isolate.
//
// Sets up the worker-side surface: `self`, postMessage, onmessage dispatch,
// close, and a navigator stub. A setInterval-driven poll loop drains
// parent→worker messages via op_worker_self_recv and fires onmessage events.

((globalThis) => {
    const ops = Deno.core.ops;
    const _wireSerialize = typeof globalThis.__bo_wire_serialize === "function"
        ? globalThis.__bo_wire_serialize
        : null;
    const _wireDeserialize = typeof globalThis.__bo_wire_deserialize === "function"
        ? globalThis.__bo_wire_deserialize
        : null;
    const _getStorageManager = typeof globalThis.__bo_get_storage_manager === "function"
        ? globalThis.__bo_get_storage_manager
        : null;
    try {
        delete globalThis.__bo_wire_serialize;
        delete globalThis.__bo_wire_deserialize;
        delete globalThis.__bo_get_storage_manager;
        delete globalThis.__bo_bind_storage_manager;
    } catch (_) {}

    // Helper: read from stealth profile or use default
    const _p = (key, fallback) => {
        if (ops.op_has_stealth_profile && ops.op_has_stealth_profile()) {
            const v = ops.op_get_profile_value(key);
            return v !== "" ? v : fallback;
        }
        return fallback;
    };
    const _pInt = (key, fallback) => {
        const v = _p(key, "");
        return v !== "" ? parseInt(v, 10) : fallback;
    };
    const _pJson = (key, fallback) => {
        const v = _p(key, "");
        if (v !== "") try { return JSON.parse(v); } catch {}
        return fallback;
    };
    // Firefox/Gecko coherence (mirrors window_bootstrap). The worker realm must
    // not leak Chrome-only APIs under a Firefox UA — bot-detection sensors also
    // run inside workers, so a Chrome-shaped WorkerNavigator there is the same
    // impersonation tell as on the main thread.
    const _isFirefox = () => /Firefox\//.test(_p("user_agent", ""));

    // The global object doubles as WorkerGlobalScope / DedicatedWorkerGlobalScope / self.
    const self = globalThis;
    self.self = self;

    const _mask = (fn, name) => {
        if (typeof fn !== "function") return;
        if (typeof globalThis._maskFunction === "function") {
            try { globalThis._maskFunction(fn, name); return; } catch (_) {}
        }
        try {
            Object.defineProperty(fn, "name", { value: name, configurable: true });
            Object.defineProperty(fn, Symbol.for("__browser_oxide_native__"), {
                value: name, configurable: true,
            });
        } catch (_) {}
    };

    // --- WorkerGlobalScope / DedicatedWorkerGlobalScope (WHATWG HTML §10.1) ---
    const _EventTargetBase = typeof globalThis.EventTarget === "function"
        ? globalThis.EventTarget
        : Object;
    if (!globalThis.WorkerGlobalScope) {
        class WorkerGlobalScope extends _EventTargetBase {
            constructor() { throw new TypeError("Illegal constructor"); }
        }
        Object.defineProperty(WorkerGlobalScope.prototype, Symbol.toStringTag, {
            value: "WorkerGlobalScope", configurable: true,
        });
        _mask(WorkerGlobalScope, "WorkerGlobalScope");
        globalThis.WorkerGlobalScope = WorkerGlobalScope;
    }
    if (!globalThis.DedicatedWorkerGlobalScope) {
        class DedicatedWorkerGlobalScope extends globalThis.WorkerGlobalScope {
            constructor() { throw new TypeError("Illegal constructor"); }
        }
        Object.defineProperty(DedicatedWorkerGlobalScope.prototype, Symbol.toStringTag, {
            value: "DedicatedWorkerGlobalScope", configurable: true,
        });
        const _dwgsNameGetter = { name() {
            if (!(this instanceof DedicatedWorkerGlobalScope)) {
                throw new TypeError("Illegal invocation");
            }
            return "";
        } }.name;
        _mask(_dwgsNameGetter, "get name");
        Object.defineProperty(DedicatedWorkerGlobalScope.prototype, "name", {
            get: _dwgsNameGetter, enumerable: true, configurable: true,
        });
        _mask(DedicatedWorkerGlobalScope, "DedicatedWorkerGlobalScope");
        globalThis.DedicatedWorkerGlobalScope = DedicatedWorkerGlobalScope;
    }
    try {
        Object.setPrototypeOf(globalThis, globalThis.DedicatedWorkerGlobalScope.prototype);
    } catch (_e) {}

    // --- WorkerLocation (WHATWG HTML §10.1.6) ---
    // Real Chrome workers expose `self.location` as a `WorkerLocation`
    // instance with prototype getters reporting the resolved worker script URL.
    const _locUrlMap = new WeakMap();
    if (!globalThis.WorkerLocation) {
        class WorkerLocation {
            constructor() { throw new TypeError("Illegal constructor"); }
            toString() {
                const u = _locUrlMap.get(this);
                if (!u) throw new TypeError("Illegal invocation");
                return u.href;
            }
        }
        Object.defineProperty(WorkerLocation.prototype, Symbol.toStringTag, {
            value: "WorkerLocation", configurable: true,
        });
        _mask(WorkerLocation, "WorkerLocation");
        _mask(WorkerLocation.prototype.toString, "toString");
        for (const prop of ["href", "origin", "protocol", "host", "hostname", "port", "pathname", "search", "hash"]) {
            const getter = { [prop]() {
                const u = _locUrlMap.get(this);
                if (!u) throw new TypeError("Illegal invocation");
                return u[prop];
            } }[prop];
            _mask(getter, "get " + prop);
            Object.defineProperty(WorkerLocation.prototype, prop, {
                get: getter, enumerable: true, configurable: true,
            });
        }
        globalThis.WorkerLocation = WorkerLocation;
    }
    if (!self.location) {
        try {
            const _workerUrl = (ops && typeof ops.op_worker_self_url === "function")
                ? ops.op_worker_self_url()
                : "";
            if (_workerUrl) {
                const _u = new URL(_workerUrl);
                const _loc = Object.create(globalThis.WorkerLocation.prototype);
                _locUrlMap.set(_loc, _u);
                self.location = _loc;
            }
        } catch (_e) {
            // URL parse failure (rare) — leave location undefined.
        }
    }

    // --- Intl Sync (matches window_bootstrap) ---
    if (ops.op_has_stealth_profile && ops.op_has_stealth_profile()) {
        const profileTz = ops.op_get_profile_value("timezone") || "Europe/Moscow";
        const profileLocale = ops.op_get_profile_value("language") || "ru-RU";
        if (globalThis.Intl) {
            const _intlClasses = ['DateTimeFormat', 'NumberFormat', 'Collator', 'PluralRules', 'RelativeTimeFormat'];
            for (const klass of _intlClasses) {
                if (globalThis.Intl[klass]) {
                    const proto = globalThis.Intl[klass].prototype;
                    const origResolved = proto.resolvedOptions;
                    proto.resolvedOptions = function() {
                        const res = origResolved.call(this);
                        res.timeZone = profileTz || res.timeZone;
                        res.locale = profileLocale || res.locale;
                        return res;
                    };
                }
            }
        }
    }

    // --- WorkerNavigator (matches StealthProfile) ---
    if (!self.navigator) {
        // navigator.userAgentData — must be present in Worker realm AND match
        // window.navigator.userAgentData and HTTP Sec-CH-UA* byte-for-byte
        // (Rust single source of truth via `stealth::ua_ch`).
        const _osName = _p("os_name", "Windows");
        const _browserFull = _p("ua_full_version", "160.0.8195.45");
        const _uaMobile = _p("ua_mobile", "false") === "true";
        const _uaFormFactors = _pJson("ua_form_factors", [_uaMobile ? "Mobile" : "Desktop"]);
        const _freezeBrands = (list) => Object.freeze(
            list.map(b => Object.freeze({ brand: String(b.brand), version: String(b.version) }))
        );
        const _brands = _freezeBrands(_pJson("ua_brands", [
            { brand: "Chromium", version: "160" },
            { brand: "Google Chrome", version: "160" },
            { brand: "Not)A;Brand", version: "99" },
        ]));
        const _fullVersionList = _freezeBrands(_pJson("ua_full_version_list", [
            { brand: "Chromium", version: "160.0.8195.45" },
            { brand: "Google Chrome", version: "160.0.8195.45" },
            { brand: "Not)A;Brand", version: "99.0.0.0" },
        ]));
        const _uaPlatformVersion = () => {
            const v = _p("platform_version", "");
            if (v) return v;
            if (_osName === "Linux") return "";
            const ver = _p("os_version", "");
            const parts = ver.split(".");
            if (parts.length >= 3) return ver;
            if (parts.length === 2) return parts[0] + "." + parts[1] + ".0";
            if (parts.length === 1 && parts[0]) return parts[0] + ".0.0";
            return "";
        };
        class WorkerNavigatorUAData {
            get brands() { return _brands; }
            get mobile() { return _uaMobile; }
            get platform() { return _osName; }
            getHighEntropyValues(hints) {
                if (!Array.isArray(hints)) {
                    return Promise.reject(new TypeError(
                        "Failed to execute 'getHighEntropyValues' on 'NavigatorUAData': The provided value cannot be converted to a sequence."
                    ));
                }
                const out = { brands: _brands, mobile: _uaMobile, platform: _osName };
                for (const h of hints) {
                    if (typeof h !== "string") continue;
                    switch (h) {
                        case "architecture": out.architecture = _p("cpu_architecture", "x86"); break;
                        case "bitness": out.bitness = _p("cpu_bitness", "64"); break;
                        case "brands": out.brands = _brands; break;
                        case "mobile": out.mobile = _uaMobile; break;
                        case "model": out.model = _p("ua_model", ""); break;
                        case "platform": out.platform = _osName; break;
                        case "platformVersion": out.platformVersion = _uaPlatformVersion(); break;
                        case "uaFullVersion": out.uaFullVersion = _browserFull; break;
                        case "fullVersionList": out.fullVersionList = _fullVersionList; break;
                        case "wow64": out.wow64 = _p("ua_wow64", "false") === "true"; break;
                        case "formFactors": out.formFactors = _uaFormFactors.slice(); break;
                        default: /* ignore unknown hints — Chrome silently drops */ break;
                    }
                }
                return Promise.resolve(out);
            }
            toJSON() {
                return {
                    brands: _brands.map(b => ({ brand: b.brand, version: b.version })),
                    mobile: _uaMobile,
                    platform: _osName,
                };
            }
        }
        Object.defineProperty(WorkerNavigatorUAData.prototype, Symbol.toStringTag, {
            value: "NavigatorUAData", configurable: true,
        });
        _mask(WorkerNavigatorUAData, "NavigatorUAData");
        for (const p of ["brands", "mobile", "platform"]) {
            const d = Object.getOwnPropertyDescriptor(WorkerNavigatorUAData.prototype, p);
            if (d && d.get) _mask(d.get, "get " + p);
        }
        _mask(WorkerNavigatorUAData.prototype.getHighEntropyValues, "getHighEntropyValues");
        _mask(WorkerNavigatorUAData.prototype.toJSON, "toJSON");
        if (!_isFirefox() && !globalThis.NavigatorUAData) {
            globalThis.NavigatorUAData = WorkerNavigatorUAData;
        }

        // Real Chrome WorkerNavigator exposes every attribute as a prototype
        // getter on `WorkerNavigator.prototype` with brand-check enforcement
        // (zero own properties on the `navigator` instance).
        class WorkerNavigator {
            constructor() { throw new TypeError("Illegal constructor"); }
        }
        Object.defineProperty(WorkerNavigator.prototype, Symbol.toStringTag, {
            value: "WorkerNavigator", configurable: true,
        });
        _mask(WorkerNavigator, "WorkerNavigator");
        globalThis.WorkerNavigator = WorkerNavigator;

        const _navValues = {
            userAgent: _p("user_agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36"),
            appVersion: _p("app_version", "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36"),
            language: _p("language", "en-US"),
            languages: Object.freeze(_pJson("languages", ["en-US", "en"])),
            platform: _p("platform", "Win32"),
            onLine: true,
            cookieEnabled: true,
            hardwareConcurrency: _pInt("hardware_concurrency", 8),
            deviceMemory: _pInt("device_memory", 8),
            appName: "Netscape",
            product: "Gecko",
            productSub: _p("product_sub", "20030107"),
            vendor: _p("vendor", "Google Inc."),
            vendorSub: _p("vendor_sub", ""),
            doNotTrack: null,
            pdfViewerEnabled: _p("pdf_viewer_enabled", "true") === "true",
            webdriver: false,
            userAgentData: new WorkerNavigatorUAData(),
        };
        if (_isFirefox()) {
            // Gecko: no userAgentData/deviceMemory (Chrome-only); vendor is "";
            // productSub is "20100101"; oscpu + buildID are Gecko-only.
            delete _navValues.userAgentData;
            delete _navValues.deviceMemory;
            _navValues.vendor = "";
            _navValues.productSub = "20100101";
            const _ffUa = _p("user_agent", "");
            const _ffM = _ffUa.match(/\(([^)]*)\)/);
            _navValues.oscpu = _ffM
                ? _ffM[1].replace(/;?\s*rv:[0-9.]+\s*/, "").replace(/^Macintosh;\s*/, "").trim()
                : "";
            _navValues.buildID = "20181001000000";
        }
        for (const prop of Object.keys(_navValues)) {
            const val = _navValues[prop];
            const getter = { [prop]() {
                if (!(this instanceof WorkerNavigator)) {
                    throw new TypeError("Illegal invocation");
                }
                return val;
            } }[prop];
            _mask(getter, "get " + prop);
            Object.defineProperty(WorkerNavigator.prototype, prop, {
                get: getter, enumerable: true, configurable: true,
            });
        }
        // Native `StorageManager` (`navigator.storage`, [SecureContext]) in
        // DedicatedWorkerGlobalScope via `webidl::cache_storage` (Wave 6).
        const _isSecureWorker = !(ops && typeof ops.op_is_secure_context === "function" && !ops.op_is_secure_context());
        if (_isSecureWorker && _getStorageManager) {
            const storageGetter = { storage() {
                if (!(this instanceof WorkerNavigator)) {
                    throw new TypeError("Illegal invocation");
                }
                return _getStorageManager();
            } }.storage;
            _mask(storageGetter, "get storage");
            Object.defineProperty(WorkerNavigator.prototype, "storage", {
                get: storageGetter, enumerable: true, configurable: true,
            });
        }
        self.navigator = Object.create(WorkerNavigator.prototype);
    }

    // Native `Performance` (humanized `now()`, `timeOrigin`, quantized
    // `memory`, User Timing, and `PerformanceObserver`) is installed directly
    // by `webidl::performance::install(scope, true)`.

    // --- postMessage: send a message to the parent thread ---
    self.postMessage = function (message, transfer) {
        // Validate transferables (same shape as main thread).
        const transferList = Array.isArray(transfer) ? transfer : [];
        for (const t of transferList) {
            if (
                t !== null &&
                !(t instanceof ArrayBuffer) &&
                !(ArrayBuffer.isView && ArrayBuffer.isView(t))
            ) {
                throw new TypeError(
                    "postMessage: transferable must be an ArrayBuffer or view"
                );
            }
        }
        let wire;
        try {
            wire = _wireSerialize ? _wireSerialize(message) : message;
        } catch (e) {
            // DataCloneError — propagate.
            throw e;
        }
        let payload;
        try {
            payload = JSON.stringify({ data: wire });
        } catch (_e) {
            payload = JSON.stringify({ data: null });
        }
        ops.op_worker_self_post(payload);
    };

    // --- close: terminate this worker ---
    // Terminating a worker from inside is rare; the parent handles cleanup.
    // We DO stop the message-pump interval here so a self-closed worker stops
    // holding `pending_intervals > 0` forever (06_ENGINE_CORRECTNESS #8) — a
    // closed DedicatedWorkerGlobalScope must not keep a live 5 ms poll.
    let _pumpId = 0;
    self.close = function () {
        if (_pumpId) {
            try { clearInterval(_pumpId); } catch (_e) {}
            _pumpId = 0;
        }
        // parent.terminate() still drives real shutdown via AtomicBool.
    };

    // --- Poll loop: drain parent→worker messages and fire message events ---
    function drainOnce() {
        while (true) {
            const s = ops.op_worker_self_recv();
            if (!s) break;
            let payload;
            try {
                payload = JSON.parse(s);
            } catch (e) {
                continue;
            }
            const data = _wireDeserialize
                ? _wireDeserialize(payload && payload.data)
                : payload && payload.data;
            const event = {
                type: "message",
                data,
                origin: "",
                lastEventId: "",
                source: null,
                ports: [],
                timeStamp: Date.now(),
            };
            // Use Event constructor from interfaces_bootstrap
            const ev = new MessageEvent("message", { data });
            self.dispatchEvent(ev);
        }
    }
    // Prime the pump every 5ms. In a later pass this can be driven by the
    // event loop directly instead of setInterval. Capture the id so
    // self.close() can clear it (see above).
    _pumpId = setInterval(drainOnce, 5);

    // --- importScripts: classic-worker synchronous script loader ---
    self.importScripts = function importScripts(...urls) {
        const base = (self.location && self.location.href) || undefined;
        for (const raw of urls) {
            let url = String(raw);
            if (!url.startsWith("blob:") && !url.startsWith("data:")) {
                try {
                    url = base ? new URL(url, base).href : new URL(url).href;
                } catch (_) {}
            }
            let source;
            if (url.startsWith("blob:")) {
                source = ops.op_blob_fetch_text(url);
                if (!source) throw new Error("importScripts failed to load blob URL " + url);
            } else if (url.startsWith("data:")) {
                const comma = url.indexOf(",");
                if (comma < 0) throw new Error("importScripts: malformed data URL");
                const meta = url.slice(5, comma);
                const body = url.slice(comma + 1);
                if (meta.endsWith(";base64")) {
                    source = atob(decodeURIComponent(body));
                } else {
                    source = decodeURIComponent(body);
                }
            } else if (url.startsWith("http://") || url.startsWith("https://")) {
                source = ops.op_worker_sync_fetch(url);
                if (!source) throw new Error("importScripts failed to load " + url);
            } else {
                throw new Error("importScripts: unsupported URL scheme: " + url);
            }
            (0, eval)(source);
        }
    };

    // MediaSource + MediaRecorder.isTypeSupported in Worker realm.
    // Some scripts read .isTypeSupported in a Worker context; without
    // this it would be an undefined receiver — real Chrome has
    // MediaSource available in DedicatedWorker since Chrome 108.
    const _mediaTypes = new Set([
        "video/mp4", 'video/mp4;codecs="avc1.42E01E,mp4a.40.2"',
        'video/mp4;codecs="avc1.640028"', "video/webm",
        'video/webm;codecs="vp8,vorbis"', 'video/webm;codecs="vp9"',
        'video/webm;codecs="vp9,opus"', "audio/mp4",
        'audio/mp4;codecs="mp4a.40.2"', "audio/webm",
        'audio/webm;codecs=opus', 'audio/webm;codecs=vorbis',
    ]);
    if (!globalThis.MediaSource) {
        globalThis.MediaSource = class MediaSource {
            static isTypeSupported(type) {
                if (typeof type !== 'string') return false;
                if (_mediaTypes.has(type)) return true;
                const base = type.split(';')[0].trim();
                return _mediaTypes.has(base);
            }
        };
    }
    if (!globalThis.MediaRecorder) {
        globalThis.MediaRecorder = class MediaRecorder {
            static isTypeSupported(type) {
                if (typeof type !== 'string') return false;
                if (_mediaTypes.has(type)) return true;
                const base = type.split(';')[0].trim();
                return _mediaTypes.has(base);
            }
        };
    }
})(globalThis);
