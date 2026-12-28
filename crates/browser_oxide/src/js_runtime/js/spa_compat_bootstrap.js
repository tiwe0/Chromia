// Modular Web Platform / SPA compatibility bootstrap.
// Runs after structured_clone.js and before cleanup_bootstrap.js in both
// BrowserJsRuntime and V8 snapshot creation.
//
// Generic Web standards implemented here (zero site-specific hacks, zero
// enumerable window leaks, native-code toString masking on all APIs):
//   1. Internal bridge mirroring (_browser_oxide._wrapNode / _setCurrentScript /
//      __pendingScripts) + single-fire script events & dynamic ES module loader.
//   2. HTMLElement.prototype.innerText (WHATWG rendered text collection + setter).
//   3. WebKitMutationObserver alias of MutationObserver.
//   4. HTMLTemplateElement.prototype.content / innerHTML / cloneNode(deep),
//      DocumentFragment ParentNode mixin & fragment unwrapping in Node mutations,
//      plus nested iframe registration after innerHTML / insertAdjacentHTML.
//   5. Iframe document mirror helper (always non-null documentElement/head/body).
// (Audio & SpeechSynthesis parity lives in sibling spa_media_bootstrap.js.)
((globalThis) => {
    const ops = Deno.core.ops;
    const _maskFn = typeof globalThis._maskFunction === "function"
        ? globalThis._maskFunction
        : (fn) => fn;
    const _domInternal = globalThis.__browser_oxide || {};
    const _getNodeId = _domInternal._getNodeId;
    const _wrapNode = _domInternal._wrapNode;
    const _setCurrentScript = _domInternal._setCurrentScript;
    const _registerAppendedIframes = _domInternal._registerAppendedIframes;

    // Install a non-constructable WebIDL prototype method with native masking.
    const _defMethod = (proto, name, fn, enumerable = true) => {
        Object.defineProperty(proto, name, {
            value: _maskFn(fn, name),
            writable: true,
            enumerable,
            configurable: true,
        });
    };

    // Install a WebIDL prototype getter/setter pair from an object literal.
    const _defAccessor = (proto, name, holder, enumerable = true) => {
        const d = Object.getOwnPropertyDescriptor(holder, name);
        const def = { enumerable, configurable: true };
        if (d.get) def.get = _maskFn(d.get, `get ${name}`);
        if (d.set) def.set = _maskFn(d.set, `set ${name}`);
        Object.defineProperty(proto, name, def);
    };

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
    // 2. HTMLElement.prototype.innerText (WHATWG rendered text steps)
    // ------------------------------------------------------------------
    const _SKIP_INNER_TEXT = new Set([
        "SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TITLE", "HEAD", "META", "LINK",
    ]);
    const _BLOCK_TAGS = new Set([
        "ADDRESS", "ARTICLE", "ASIDE", "BLOCKQUOTE", "CENTER", "DD", "DETAILS",
        "DIALOG", "DIV", "DL", "DT", "FIELDSET", "FIGCAPTION", "FIGURE", "FOOTER",
        "FORM", "H1", "H2", "H3", "H4", "H5", "H6", "HEADER", "HR", "LI", "MAIN",
        "NAV", "OL", "P", "PRE", "SECTION", "SUMMARY", "TABLE", "TBODY", "TFOOT",
        "THEAD", "TR", "UL",
    ]);
    const _RE_DISPLAY_NONE = /(?:^|;)\s*display\s*:\s*none\b/i;
    const _RE_VIS_HIDDEN = /(?:^|;)\s*visibility\s*:\s*(hidden|collapse)\b/i;
    const _RE_VIS_VISIBLE = /(?:^|;)\s*visibility\s*:\s*visible\b/i;
    const _RE_WS_PRE = /(?:^|;)\s*white-space\s*:\s*(pre|pre-wrap|break-spaces)\b/i;

    function _elDisplayNone(nodeId, styleAttr) {
        if (ops.op_dom_has_attribute(nodeId, "hidden")) return true;
        if (styleAttr && _RE_DISPLAY_NONE.test(styleAttr)) return true;
        try {
            if (typeof ops.op_dom_get_computed_style === "function") {
                const disp = ops.op_dom_get_computed_style(nodeId, "display");
                if (disp && disp.trim().toLowerCase() === "none") return true;
            }
        } catch (_) {}
        return false;
    }

    function _collectInnerText(rootNode) {
        const rootId = _getNodeId(rootNode);
        if (rootId === -1) return "";
        // Items: number (1|2 required line breaks), string (collapsed text),
        // { pre: string } (verbatim text/tab), or { br: true } (explicit <br>).
        const items = [];
        const walk = (nodeId, inPre, visHidden) => {
            const kids = ops.op_dom_get_children(nodeId);
            for (let i = 0; i < kids.length; i++) {
                const cid = kids[i];
                const nt = ops.op_dom_get_node_type(cid);
                if (nt === 3) {
                    if (visHidden) continue;
                    const raw = ops.op_dom_get_text_content(cid);
                    if (!raw) continue;
                    if (inPre) {
                        items.push({ pre: raw.replace(/\r\n?/g, "\n") });
                    } else {
                        const collapsed = raw.replace(/[ \t\r\n\f]+/g, " ");
                        if (collapsed) items.push(collapsed);
                    }
                } else if (nt === 1) {
                    const tag = ops.op_dom_get_tag_name(cid).toUpperCase();
                    if (_SKIP_INNER_TEXT.has(tag)) continue;
                    const styleAttr = ops.op_dom_get_attribute(cid, "style") || "";
                    if (_elDisplayNone(cid, styleAttr)) continue;
                    if (tag === "BR") {
                        if (!visHidden) items.push({ br: true });
                        continue;
                    }
                    let nextVis = visHidden;
                    if (styleAttr) {
                        if (_RE_VIS_HIDDEN.test(styleAttr)) nextVis = true;
                        else if (_RE_VIS_VISIBLE.test(styleAttr)) nextVis = false;
                    }
                    const nextPre = inPre || tag === "PRE" || (!!styleAttr && _RE_WS_PRE.test(styleAttr));
                    const req = tag === "P" ? 2 : (_BLOCK_TAGS.has(tag) ? 1 : 0);
                    if (req) items.push(req);
                    walk(cid, nextPre, nextVis);
                    if (req) items.push(req);
                    if ((tag === "TD" || tag === "TH") && i + 1 < kids.length &&
                        ops.op_dom_get_node_type(kids[i + 1]) === 1) {
                        const ntTag = ops.op_dom_get_tag_name(kids[i + 1]).toUpperCase();
                        if (ntTag === "TD" || ntTag === "TH") items.push({ pre: "\t" });
                    }
                }
            }
        };

        const rootTag = ops.op_dom_get_tag_name(rootId).toUpperCase();
        const rootStyle = ops.op_dom_get_attribute(rootId, "style") || "";
        walk(rootId, rootTag === "PRE" || (!!rootStyle && _RE_WS_PRE.test(rootStyle)), false);

        // Merge consecutive required line-break counts and trim non-pre spaces
        // adjacent to line breaks while keeping <pre> segments verbatim.
        const out = [];
        const isPreSeg = [];
        let pendingBreak = 0;
        let hasContent = false;
        const trimTrailingSpaces = () => {
            while (out.length > 0 && !isPreSeg[out.length - 1]) {
                const t = out[out.length - 1].replace(/ +$/, "");
                if (t.length > 0) { out[out.length - 1] = t; break; }
                out.pop();
                isPreSeg.pop();
            }
        };
        const flushBreak = (trimAlways) => {
            if (pendingBreak > 0) {
                trimTrailingSpaces();
                out.push("\n".repeat(pendingBreak));
                isPreSeg.push(false);
                pendingBreak = 0;
            } else if (trimAlways) {
                trimTrailingSpaces();
            }
        };
        for (let i = 0; i < items.length; i++) {
            const it = items[i];
            if (typeof it === "number") {
                if (hasContent && it > pendingBreak) pendingBreak = it;
            } else if (typeof it === "string") {
                const prev = out.length > 0 ? out[out.length - 1] : "";
                let seg = it;
                if (!hasContent || pendingBreak > 0 || prev.endsWith("\n") || prev.endsWith(" ")) {
                    seg = seg.replace(/^ +/, "");
                }
                if (!seg.length) continue;
                flushBreak(false);
                out.push(seg);
                isPreSeg.push(false);
                hasContent = true;
            } else if (it.br) {
                flushBreak(true);
                out.push("\n");
                isPreSeg.push(false);
                hasContent = true;
            } else if (it.pre) {
                flushBreak(false);
                out.push(it.pre);
                isPreSeg.push(true);
                hasContent = true;
            }
        }
        trimTrailingSpaces();
        return out.join("");
    }

    if (typeof globalThis.HTMLElement === "function") {
        _defAccessor(globalThis.HTMLElement.prototype, "innerText", {
            get innerText() { return _collectInnerText(this); },
            set innerText(val) {
                // [LegacyNullToEmptyString]: null -> "", undefined -> "undefined"
                const str = val === null ? "" : String(val);
                while (this.firstChild) this.removeChild(this.firstChild);
                if (!str) return;
                const parts = str.split(/\r\n|\r|\n/);
                for (let i = 0; i < parts.length; i++) {
                    if (parts[i].length > 0) {
                        this.appendChild(globalThis.document.createTextNode(parts[i]));
                    }
                    if (i < parts.length - 1) {
                        this.appendChild(globalThis.document.createElement("br"));
                    }
                }
            },
        }, true);
    }

    // ------------------------------------------------------------------
    // 3. WebKitMutationObserver alias (matches Chrome: === MutationObserver)
    // ------------------------------------------------------------------
    if (typeof globalThis.MutationObserver === "function") {
        Object.defineProperty(globalThis, "WebKitMutationObserver", {
            value: globalThis.MutationObserver,
            writable: true,
            enumerable: false,
            configurable: true,
        });
    }

    // ------------------------------------------------------------------
    // 4. HTMLTemplateElement.content, DocumentFragment ParentNode & unwrapping
    // ------------------------------------------------------------------
    const _templateContentMap = new WeakMap();
    const _templateFragIds = new Map();
    let _matchHostId = -1;

    function _elementMatchesTopSelector(elId, selector) {
        if (_matchHostId === -1 || ops.op_dom_get_node_type(_matchHostId) !== 1) {
            _matchHostId = ops.op_dom_create_element("div");
        }
        const cloneId = ops.op_dom_clone_node(elId, false);
        ops.op_dom_append_child(_matchHostId, cloneId);
        let matched = false;
        try { matched = ops.op_dom_query_selector(_matchHostId, selector) === cloneId; } catch (_) {}
        ops.op_dom_remove_child(_matchHostId, cloneId);
        return matched;
    }

    function _queryFragment(fragId, selector, firstOnly) {
        const hits = [];
        const topEls = ops.op_dom_get_child_elements(fragId);
        for (let i = 0; i < topEls.length; i++) {
            const eid = topEls[i];
            if (_elementMatchesTopSelector(eid, selector)) {
                if (firstOnly) return _wrapNode(eid);
                hits.push(eid);
            }
            if (firstOnly) {
                const sub = ops.op_dom_query_selector(eid, selector);
                if (sub !== -1 && sub !== null) return _wrapNode(sub);
            } else {
                const subAll = ops.op_dom_query_selector_all(eid, selector);
                for (let j = 0; j < subAll.length; j++) hits.push(subAll[j]);
            }
        }
        return firstOnly ? null : new globalThis.NodeList(hits);
    }

    function _getTemplateContent(tpl) {
        let frag = _templateContentMap.get(tpl);
        if (frag) return frag;
        const tplId = _getNodeId(tpl);
        const existingId = _templateFragIds.get(tplId);
        if (existingId !== undefined && ops.op_dom_get_node_type(existingId) === 11) {
            frag = _wrapNode(existingId);
        } else {
            frag = globalThis.document.createDocumentFragment();
            const fragId = _getNodeId(frag);
            _templateFragIds.set(tplId, fragId);
            // html5ever attaches parsed <template> children directly to the element;
            // adopt them into the inert content DocumentFragment via raw ops.
            const rawChildren = ops.op_dom_get_children(tplId);
            for (let i = 0; i < rawChildren.length; i++) {
                ops.op_dom_append_child(fragId, rawChildren[i]);
            }
        }
        _templateContentMap.set(tpl, frag);
        return frag;
    }

    if (typeof globalThis.DocumentFragment === "function" && typeof globalThis.Element === "function") {
        const fragProto = globalThis.DocumentFragment.prototype;
        const elProto = globalThis.Element.prototype;
        for (const prop of ["children", "firstElementChild", "lastElementChild", "childElementCount", "append", "prepend", "replaceChildren"]) {
            if (!Object.getOwnPropertyDescriptor(fragProto, prop)) {
                const d = Object.getOwnPropertyDescriptor(elProto, prop);
                if (d) Object.defineProperty(fragProto, prop, d);
            }
        }
        const fragQuery = {
            querySelector(sel) { return _queryFragment(_getNodeId(this), sel, true); },
            querySelectorAll(sel) { return _queryFragment(_getNodeId(this), sel, false); },
            getElementById(id) {
                const target = String(id);
                const find = (pid) => {
                    const els = ops.op_dom_get_child_elements(pid);
                    for (let i = 0; i < els.length; i++) {
                        if (ops.op_dom_get_attribute(els[i], "id") === target) return _wrapNode(els[i]);
                        const hit = find(els[i]);
                        if (hit) return hit;
                    }
                    return null;
                };
                return find(_getNodeId(this));
            },
        };
        for (const name of ["querySelector", "querySelectorAll", "getElementById"]) {
            _defMethod(fragProto, name, fragQuery[name]);
        }
    }

    if (typeof globalThis.HTMLTemplateElement === "function") {
        const tplProto = globalThis.HTMLTemplateElement.prototype;
        const origCloneNode = globalThis.Node.prototype.cloneNode;
        const _cloneTemplateContent = (srcTpl, dstTpl) => {
            const dstId = _getNodeId(_getTemplateContent(dstTpl));
            // Clear any pre-existing children on dstId (e.g. raw Rust children
            // already cloned by rawCloneNode before _getTemplateContent adopted them).
            const existing = ops.op_dom_get_children(dstId);
            for (let i = 0; i < existing.length; i++) ops.op_dom_remove_child(dstId, existing[i]);
            // Use Node.prototype.cloneNode (not raw origCloneNode) so multi-level
            // nested <template> descendants also recursively clone their .content.
            const clonedFrag = globalThis.Node.prototype.cloneNode.call(_getTemplateContent(srcTpl), true);
            const kids = ops.op_dom_get_children(_getNodeId(clonedFrag));
            for (let i = 0; i < kids.length; i++) ops.op_dom_append_child(dstId, kids[i]);
        };
        const tplApi = {
            get content() { return _getTemplateContent(this); },
            get innerHTML() { return ops.op_dom_get_inner_html(_getNodeId(_getTemplateContent(this))); },
            set innerHTML(val) { ops.op_dom_set_inner_html(_getNodeId(_getTemplateContent(this)), String(val)); },
            cloneNode(deep = false) {
                const clone = origCloneNode.call(this, false);
                if (deep) _cloneTemplateContent(this, clone);
                return clone;
            },
        };
        _defAccessor(tplProto, "content", tplApi, true);
        _defAccessor(tplProto, "innerHTML", tplApi, true);
        _defMethod(tplProto, "cloneNode", tplApi.cloneNode);
        _bo.__cloneTemplateContent = _cloneTemplateContent;
    }

    // Unwrap DocumentFragment (nodeType === 11, not ShadowRoot) in Node mutations
    if (typeof globalThis.Node === "function") {
        const nodeProto = globalThis.Node.prototype;
        const rawAppend = nodeProto.appendChild;
        const rawInsert = nodeProto.insertBefore;
        const rawReplace = nodeProto.replaceChild;
        const isDocFrag = (n) => !!n && n.nodeType === 11 && !n.host;
        const drainFrag = (frag, fn) => {
            let prev = null;
            while (frag.firstChild && frag.firstChild !== prev) {
                prev = frag.firstChild;
                fn(prev);
            }
            return frag;
        };
        const mutators = {
            appendChild(child) {
                if (isDocFrag(child) && child !== this) {
                    return drainFrag(child, (n) => rawAppend.call(this, n));
                }
                return rawAppend.call(this, child);
            },
            insertBefore(newChild, refChild) {
                if (isDocFrag(newChild) && newChild !== this) {
                    if (refChild == null) return this.appendChild(newChild);
                    return drainFrag(newChild, (n) => rawInsert.call(this, n, refChild));
                }
                return rawInsert.call(this, newChild, refChild);
            },
            replaceChild(newChild, oldChild) {
                if (isDocFrag(newChild) && newChild !== this) {
                    this.insertBefore(newChild, oldChild);
                    return this.removeChild(oldChild);
                }
                return rawReplace.call(this, newChild, oldChild);
            },
        };
        for (const name of ["appendChild", "insertBefore", "replaceChild"]) {
            _defMethod(nodeProto, name, mutators[name]);
        }
    }

    // Register nested iframes inserted via innerHTML / insertAdjacentHTML on connected nodes
    if (typeof globalThis.Element === "function" && typeof _registerAppendedIframes === "function") {
        const elProto = globalThis.Element.prototype;
        const htmlDesc = Object.getOwnPropertyDescriptor(elProto, "innerHTML");
        if (htmlDesc && htmlDesc.set) {
            const origSet = htmlDesc.set;
            const holder = {
                set innerHTML(val) {
                    const str = String(val);
                    origSet.call(this, str);
                    if (this.isConnected && /<iframe\b/i.test(str)) {
                        try { _registerAppendedIframes(this); } catch (_) {}
                    }
                },
            };
            Object.defineProperty(elProto, "innerHTML", {
                get: htmlDesc.get,
                set: _maskFn(Object.getOwnPropertyDescriptor(holder, "innerHTML").set, "set innerHTML"),
                enumerable: htmlDesc.enumerable,
                configurable: true,
            });
        }
        const origAdj = elProto.insertAdjacentHTML;
        if (typeof origAdj === "function") {
            _defMethod(elProto, "insertAdjacentHTML", ({
                insertAdjacentHTML(position, html) {
                    const str = String(html);
                    origAdj.call(this, position, str);
                    if (/<iframe\b/i.test(str)) {
                        const root = (position === "beforebegin" || position === "afterend") ? this.parentNode : this;
                        if (root && root.isConnected) {
                            try { _registerAppendedIframes(root); } catch (_) {}
                        }
                    }
                },
            }).insertAdjacentHTML);
        }
    }

    // ------------------------------------------------------------------
    // 5. Iframe document mirror helper (non-null documentElement/head/body)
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
            querySelectorAll() { return new globalThis.NodeList([]); },
            getBoundingClientRect() { return new globalThis.DOMRect(); },
            cloneNode(_deep) { return _bo.__mkIframeMirror(tag, mirror.innerHTML, onAppend); },
        };
        return mirror;
    };

    // Warm-reuse reset hook invoked by dom_bootstrap.js:__resetDomRegistries()
    _bo.__resetSpaState = function __resetSpaState() {
        _bo.__pendingScripts = 0;
        _templateFragIds.clear();
        _matchHostId = -1;
        if (typeof _bo.__resetSpaDomExtras === "function") _bo.__resetSpaDomExtras();
    };
})(globalThis);
