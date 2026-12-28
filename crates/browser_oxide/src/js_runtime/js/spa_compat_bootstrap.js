// Modular Web Platform / SPA compatibility bootstrap.
// Runs after structured_clone.js and before cleanup_bootstrap.js in both
// BrowserJsRuntime and V8 snapshot creation.
//
// Generic Web standards implemented here (zero site-specific hacks, zero
// enumerable window leaks, native-code toString masking on all APIs):
//   1. Internal bridge mirroring (_browser_oxide._wrapNode / _setCurrentScript /
//      __pendingScripts) + single-fire script events & dynamic ES module loader.
//   2. Iframe document mirror & cross-origin proxy helpers.
// (HTMLElement.innerText, HTMLTemplateElement, DocumentFragment, Node, and
//  WebKitMutationObserver are implemented natively in `webidl::dom` / `observers`.)
((globalThis) => {
    const _domInternal = globalThis.__browser_oxide || {};
    const _getNodeId = _domInternal._getNodeId;
    const _wrapNode = _domInternal._wrapNode;
    const _setCurrentScript = _domInternal._setCurrentScript;
    const _addDynamicStylesheet = _domInternal._addDynamicStylesheet;
    const _wops = (typeof Deno !== "undefined" && Deno.core && Deno.core.ops) || null;
    const _unrefOp = (typeof Deno !== "undefined" && Deno.core && typeof Deno.core.unrefOpPromise === "function")
        ? Deno.core.unrefOpPromise
        : null;
    let _bgSetTimeout = typeof globalThis.__bgSetTimeout === "function" ? globalThis.__bgSetTimeout : null;
    const _maskFn = typeof globalThis._maskFunction === "function" ? globalThis._maskFunction : null;

    if (!globalThis._browser_oxide) {
        Object.defineProperty(globalThis, "_browser_oxide", {
            value: Object.create(null),
            enumerable: false,
            configurable: true,
            writable: true,
        });
    }
    const _bo = globalThis._browser_oxide;
    if (typeof _getNodeId === "function") _bo._getNodeId = _getNodeId;
    if (typeof _wrapNode === "function") _bo._wrapNode = _wrapNode;
    if (typeof _setCurrentScript === "function") _bo._setCurrentScript = _setCurrentScript;
    if (_domInternal._baseUrl && !_bo._baseUrl) _bo._baseUrl = _domInternal._baseUrl;
    _bo.__pendingScripts = 0;

    // Bind native Wave 5 wire serializer/deserializer (works in both non-snapshot
    // startup and post-snapshot restore via one-shot `__bo_bind_wire_*` hooks).
    if (typeof globalThis.__bo_wire_serialize === "function") {
        _bo.serializeForWire = globalThis.__bo_wire_serialize;
        try { delete globalThis.__bo_wire_serialize; } catch (_) {}
    } else {
        Object.defineProperty(globalThis, "__bo_bind_wire_serialize", {
            value(fn) {
                if (typeof fn === "function") _bo.serializeForWire = fn;
                try { delete globalThis.__bo_bind_wire_serialize; } catch (_) {}
            },
            configurable: true, enumerable: false, writable: true,
        });
    }
    if (typeof globalThis.__bo_wire_deserialize === "function") {
        _bo.deserializeFromWire = globalThis.__bo_wire_deserialize;
        try { delete globalThis.__bo_wire_deserialize; } catch (_) {}
    } else {
        Object.defineProperty(globalThis, "__bo_bind_wire_deserialize", {
            value(fn) {
                if (typeof fn === "function") _bo.deserializeFromWire = fn;
                try { delete globalThis.__bo_bind_wire_deserialize; } catch (_) {}
            },
            configurable: true, enumerable: false, writable: true,
        });
    }

    // ------------------------------------------------------------------
    // 1. Dynamic <script> events (single-fire) & dynamic ES module loader
    // ------------------------------------------------------------------
    function _recordScriptError(err, source) {
        const baseMsg = String((err && err.message) || err);
        const stackPart = err && err.stack ? "\n" + String(err.stack).substring(0, 800) : "";
        const formatted = `${baseMsg} @${source || "inline"}:0${stackPart}`;
        try { console.error(`[DOM] script error (${source || "inline"}): ${baseMsg}${stackPart}`); } catch (_) {}
        try {
            if (!Array.isArray(globalThis.__scriptErrors)) {
                Object.defineProperty(globalThis, "__scriptErrors", {
                    value: [], enumerable: false, configurable: true, writable: true,
                });
            }
            globalThis.__scriptErrors.push(formatted);
        } catch (_) {}
    }

    function _fireScriptEvent(scriptEl, type) {
        if (!scriptEl) return;
        // event_bootstrap.js _fireListeners invokes both target['on' + type]
        // and addEventListener listeners on dispatchEvent — calling dispatchEvent
        // alone avoids double-firing onload/onerror.
        if (typeof scriptEl.dispatchEvent === "function") {
            try {
                scriptEl.dispatchEvent(new Event(type));
                return;
            } catch (_) {}
        }
        const handler = scriptEl["on" + type];
        if (typeof handler === "function") {
            try { handler.call(scriptEl, new Event(type)); } catch (_) {}
        }
    }

    function _loadDynamicModule(scriptEl, fullUrl, inlineCode) {
        const spec = fullUrl
            || (inlineCode && inlineCode.trim()
                ? "data:text/javascript;charset=utf-8," + encodeURIComponent(inlineCode)
                : null);
        if (!spec) return;
        _bo.__pendingScripts = (_bo.__pendingScripts || 0) + 1;
        import(spec).then(
            () => {
                _bo.__pendingScripts = Math.max(0, (_bo.__pendingScripts || 1) - 1);
                if (fullUrl) _fireScriptEvent(scriptEl, "load");
            },
            (err) => {
                _bo.__pendingScripts = Math.max(0, (_bo.__pendingScripts || 1) - 1);
                _recordScriptError(err, fullUrl || "inline-module");
                if (fullUrl) _fireScriptEvent(scriptEl, "error");
            }
        );
    }

    // HTML §4.2.4 dynamic `<link rel="stylesheet">` fetch + load/error events
    // (unblocks Vite/SvelteKit/Webpack/Next.js CSS preload Promises and feeds
    // dynamically loaded stylesheets into Rust CSSOM/layout).
    const _loadedStylesheetLinks = new WeakSet();
    function _loadDynamicStylesheet(linkEl) {
        if (!linkEl || _loadedStylesheetLinks.has(linkEl)) return;
        const rel = String((linkEl.getAttribute && linkEl.getAttribute("rel")) || "")
            .trim()
            .toLowerCase();
        if (!rel || !rel.split(/\s+/).includes("stylesheet")) return;
        const rawHref = String((linkEl.getAttribute && linkEl.getAttribute("href")) || "").trim();
        if (!rawHref) return;
        _loadedStylesheetLinks.add(linkEl);
        let url = linkEl.href || rawHref;
        if (!/^[a-z][a-z0-9+.-]*:/i.test(url)) {
            try {
                url = new URL(rawHref, (globalThis.location && globalThis.location.href) || undefined).href;
            } catch (_) {}
        }
        _bo.__pendingScripts = (_bo.__pendingScripts || 0) + 1;
        (async () => {
            try {
                const resp = await globalThis.fetch(url);
                if (resp && resp.ok) {
                    const css = await resp.text();
                    if (css && typeof _addDynamicStylesheet === "function" && linkEl.isConnected && !linkEl.disabled) {
                        const media = String((linkEl.getAttribute && linkEl.getAttribute("media")) || "").trim();
                        const mediaOk = !media
                            || media.toLowerCase() === "all"
                            || (typeof globalThis.matchMedia === "function" && globalThis.matchMedia(media).matches);
                        if (mediaOk) _addDynamicStylesheet(css);
                    }
                    _fireScriptEvent(linkEl, "load");
                } else {
                    _fireScriptEvent(linkEl, "error");
                }
            } catch (_err) {
                _fireScriptEvent(linkEl, "error");
            } finally {
                _bo.__pendingScripts = Math.max(0, (_bo.__pendingScripts || 1) - 1);
            }
        })();
    }

    _bo.__recordScriptError = _recordScriptError;
    _bo.__fireScriptEvent = _fireScriptEvent;
    _bo.__loadDynamicModule = _loadDynamicModule;
    _bo.__loadDynamicStylesheet = _loadDynamicStylesheet;

    // ------------------------------------------------------------------
    // 2. HTMLElement.innerText, WebKitMutationObserver, HTMLTemplateElement,
    //    DocumentFragment ParentNode mixin, and Node fragment unwrapping are
    //    implemented natively in `webidl::dom` (Wave 3B) & `webidl::observers`.
    // ------------------------------------------------------------------

    // ------------------------------------------------------------------
    // 3. Iframe document mirror helper (non-null documentElement/head/body)
    // ------------------------------------------------------------------
    const _xOrigin = (u) => {
        const m = u && String(u).match(/^(https?:\/\/[^/?#:]+(?::\d+)?)/i);
        return m ? m[1].toLowerCase() : "null";
    };

    // Check if an iframe's src resolves to a cross-origin URL (allowing relative
    // URLs, about:blank, about:srcdoc, and javascript: as same-origin).
    _bo.__makeCrossOriginProxy = function _makeCrossOriginProxy(el) {
        try {
            const raw = (el && typeof el.getAttribute === "function")
                ? (el.getAttribute("src") || el.src || "")
                : (el && el.src || "");
            const trimmed = String(raw || "").trim();
            if (!trimmed || /^about:(blank|srcdoc)$/i.test(trimmed) || /^javascript:/i.test(trimmed)) return null;
            const pHref = (globalThis.location && globalThis.location.href) || "";
            const pOrig = _xOrigin(pHref);
            let resolved = trimmed;
            if (!/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) {
                try { resolved = new URL(trimmed, pHref || undefined).href; } catch (_) {}
            }
            const sOrig = _xOrigin(resolved);
            // Opaque origins ("null", e.g. data: inside about:blank) are never same-origin.
            if (sOrig !== "null" && sOrig === pOrig) return null;
            const msg = 'Blocked a frame with origin "' + pOrig + '" from accessing a cross-origin frame.';
            return new Proxy({}, {
                get(_t, p) { if (typeof p === "symbol") return undefined; throw new DOMException(msg, "SecurityError"); },
                set() { throw new DOMException(msg, "SecurityError"); },
                has() { return false; },
            });
        } catch (_) {
            return null;
        }
    };

    // Bind nested iframe registration for an iframe's child window/document mirror.
    _bo.__makeChildIframeTracker = function _makeChildIframeTracker(getWin) {
        const frames = [];
        let cwRef = null;
        let setProp = null;
        return {
            bind(cw, sp) { cwRef = cw; setProp = sp; },
            onAppend(node) {
                if (!node || typeof globalThis.HTMLIFrameElement === "undefined") return;
                const list = node instanceof globalThis.HTMLIFrameElement
                    ? [node]
                    : (typeof node.getElementsByTagName === "function"
                        ? Array.from(node.getElementsByTagName("iframe")) : []);
                for (let i = 0; i < list.length; i++) {
                    if (frames.includes(list[i])) continue;
                    const idx = frames.length;
                    frames.push(list[i]);
                    const nestedWin = getWin(list[i]);
                    if (setProp) {
                        setProp(String(idx), nestedWin);
                        setProp("length", frames.length);
                    }
                    if (cwRef) {
                        try { cwRef[idx] = nestedWin; cwRef.length = frames.length; } catch (_) {}
                    }
                }
            },
        };
    };

    // ------------------------------------------------------------------
    // 4. HTML §10.2.5 / §10.2.6 Worker URL resolution & SharedWorker bridge
    // ------------------------------------------------------------------
    function _resolveWorkerUrl(rawUrl) {
        const s = String(rawUrl);
        if (s.startsWith("blob:") || s.startsWith("data:")) return s;
        try {
            const base = (globalThis.location && globalThis.location.href) || "";
            return base && base !== "about:blank" ? new URL(s, base).href : new URL(s).href;
        } catch (_) {
            return s;
        }
    }

    function _resolveWorkerScript(url) {
        const s = String(url);
        if (s.startsWith("blob:")) {
            try { return (_wops && _wops.op_blob_fetch_text && _wops.op_blob_fetch_text(s)) || ""; } catch (_) { return ""; }
        }
        if (s.startsWith("data:")) {
            try {
                const comma = s.indexOf(",");
                if (comma < 0) return "";
                const body = s.slice(comma + 1);
                return s.slice(5, comma).endsWith(";base64")
                    ? atob(decodeURIComponent(body))
                    : decodeURIComponent(body);
            } catch (_) { return ""; }
        }
        if (s.startsWith("http:") || s.startsWith("https:")) {
            try { return (_wops && _wops.op_worker_sync_fetch && _wops.op_worker_sync_fetch(s)) || ""; } catch (_) { return ""; }
        }
        return "";
    }

    // Await messages from a Worker / SharedWorker without pinning the event loop
    // forever when a long-lived background worker goes idle: keep the op ref'ed
    // for 250ms so freshly spawned workers and active turns complete inside
    // `evaluate_async`, then unref via `Deno.core.unrefOpPromise` (unless
    // `__keepLongTimersRefed` is active for challenge pages).
    function _awaitWorkerMessages(getId, onData) {
        const drainOnce = () => {
            const id = getId();
            if (!id || !_wops || typeof _wops.op_worker_await_message !== "function") return;
            const p = _wops.op_worker_await_message(id);
            let settled = false;
            if (_unrefOp && !globalThis.__keepLongTimersRefed) {
                const unrefLater = () => {
                    if (!settled && !globalThis.__keepLongTimersRefed) {
                        try { _unrefOp(p); } catch (_) {}
                    }
                };
                const bg = _bgSetTimeout
                    || (typeof globalThis.__bgSetTimeout === "function" ? (_bgSetTimeout = globalThis.__bgSetTimeout) : null);
                if (bg) {
                    bg(unrefLater, 250);
                } else {
                    try { _unrefOp(p); } catch (_) {}
                }
            }
            p.then((raw) => {
                settled = true;
                if (!raw || !getId()) return;
                let parsed = null;
                try { parsed = JSON.parse(raw); } catch (_) { return drainOnce(); }
                const data = typeof _bo.deserializeFromWire === "function"
                    ? _bo.deserializeFromWire(parsed && parsed.data)
                    : (parsed && parsed.data);
                try { onData(data); } catch (_) {}
                drainOnce();
            }).catch(() => { settled = true; });
        };
        drainOnce();
    }

    function _initSharedWorker(sw, scriptURL, options) {
        const resolvedUrl = _resolveWorkerUrl(scriptURL);
        const name = typeof options === "string"
            ? options
            : ((options && options.name != null) ? String(options.name) : "");
        const isModule = !!(options && typeof options === "object" && options.type === "module");
        const ch = new MessageChannel();
        const userPort = ch.port1;
        const bridgePort = ch.port2;
        sw.port = userPort;
        sw.onerror = null;
        sw._url = resolvedUrl;

        const fireErr = (msg) => {
            Promise.resolve().then(() => {
                try {
                    const ev = typeof ErrorEvent === "function"
                        ? new ErrorEvent("error", { message: msg, filename: resolvedUrl })
                        : new Event("error");
                    sw.dispatchEvent(ev);
                } catch (_) {}
            });
        };

        const script = _resolveWorkerScript(resolvedUrl);
        if (!script || !_wops || typeof _wops.op_worker_spawn !== "function") {
            fireErr("SharedWorker script could not be resolved: " + resolvedUrl);
            return;
        }

        let wid = _wops.op_worker_spawn(script, name, isModule, resolvedUrl, true);
        if (!wid || wid <= 0) {
            wid = 0;
            fireErr("SharedWorker failed to spawn: " + resolvedUrl);
            return;
        }
        sw._id = wid;

        const terminate = () => {
            if (wid) {
                const id = wid;
                wid = 0;
                sw._id = 0;
                try { _wops.op_worker_terminate(id); } catch (_) {}
            }
            try { bridgePort.close(); } catch (_) {}
        };

        const origClose = userPort.close;
        const closeFn = function close() {
            try { origClose.call(userPort); } catch (_) {}
            terminate();
        };
        if (_maskFn) {
            try { _maskFn(closeFn, "close"); } catch (_) {}
        }
        Object.defineProperty(userPort, "close", {
            value: closeFn,
            writable: true,
            configurable: true,
            enumerable: false,
        });

        bridgePort.onmessage = (ev) => {
            if (!wid) return;
            let wire;
            try {
                wire = typeof _bo.serializeForWire === "function"
                    ? _bo.serializeForWire(ev.data)
                    : ev.data;
            } catch (_) {
                wire = ev.data;
            }
            let payload;
            try {
                payload = JSON.stringify({ data: wire });
            } catch (_) {
                payload = JSON.stringify({ data: null });
            }
            try { _wops.op_worker_post_to_worker(wid, payload); } catch (_) {}
        };

        _awaitWorkerMessages(() => wid, (data) => {
            try { bridgePort.postMessage(data); } catch (_) {}
        });
    }

    _bo.__resolveWorkerUrl = _resolveWorkerUrl;
    _bo.__resolveWorkerScript = _resolveWorkerScript;
    _bo.__awaitWorkerMessages = _awaitWorkerMessages;
    _bo.__initSharedWorker = _initSharedWorker;

    // Warm-reuse reset hook invoked by dom_bootstrap.js:__resetDomRegistries()
    _bo.__resetSpaState = function __resetSpaState() {
        _bo.__pendingScripts = 0;
    };
})(globalThis);
