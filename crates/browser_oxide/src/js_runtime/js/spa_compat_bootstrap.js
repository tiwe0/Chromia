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
    const _newNodeList = _domInternal._newNodeList || ((ids) => ids.map(_wrapNode));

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

    _bo.__recordScriptError = _recordScriptError;
    _bo.__fireScriptEvent = _fireScriptEvent;
    _bo.__loadDynamicModule = _loadDynamicModule;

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

    _bo.__mkIframeMirror = function _mkIframeMirror(tag, inner, onAppend) {
        const html = inner || "";
        const attrs = Object.create(null);
        const kids = [];
        const mirror = {
            tagName: tag.toUpperCase(),
            localName: tag.toLowerCase(),
            nodeName: tag.toUpperCase(),
            nodeType: 1,
            innerHTML: html,
            outerHTML: "<" + tag + ">" + html + "</" + tag + ">",
            textContent: "",
            innerText: "",
            children: kids,
            childNodes: kids,
            get firstChild() { return kids[0] || null; },
            get lastChild() { return kids[kids.length - 1] || null; },
            parentNode: null,
            style: { cssText: "", setProperty() {}, getPropertyValue() { return ""; }, removeProperty() { return ""; } },
            classList: { add() {}, remove() {}, toggle() { return false; }, contains() { return false; } },
            getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
            setAttribute(k, v) { attrs[String(k)] = String(v); },
            hasAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k); },
            removeAttribute(k) { delete attrs[String(k)]; },
            appendChild(c) {
                if (c) {
                    kids.push(c);
                    if (typeof onAppend === "function") { try { onAppend(c); } catch (_) {} }
                }
                return c;
            },
            removeChild(c) { const idx = kids.indexOf(c); if (idx >= 0) kids.splice(idx, 1); return c; },
            querySelector() { return null; },
            querySelectorAll() { return _newNodeList([]); },
            getBoundingClientRect() { return new globalThis.DOMRect(); },
            cloneNode(_deep) { return _bo.__mkIframeMirror(tag, mirror.innerHTML, onAppend); },
        };
        return mirror;
    };

    // Warm-reuse reset hook invoked by dom_bootstrap.js:__resetDomRegistries()
    _bo.__resetSpaState = function __resetSpaState() {
        _bo.__pendingScripts = 0;
    };
})(globalThis);
