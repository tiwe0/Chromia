// Modular Web Platform DOM / History / Range / SVG / CharacterData bootstrap.
// Runs right after spa_media_bootstrap.js and before cleanup_bootstrap.js in
// both BrowserJsRuntime and V8 snapshot creation.
//
// Generic Web standards implemented here (zero site-specific hacks, zero
// enumerable window leaks, native-code toString masking on all APIs):
//   1. History.prototype.scrollRestoration getter + setter (HTML §7.4.2.1).
//   2. Range.prototype full selection, cloning, and layout rect APIs (DOM §5.5).
//   3. SVGElement subclass + getBBox() + SVGTextContentElement text metrics.
//   4. CharacterData prototype chain, ChildNode mixin on Text/Comment,
//      genuine Rust Comment creation/data, in-place Text nodeValue/data mutation
//      (via _rebindNodeId), and nested <template> deep cloning in cloneNode/importNode.
((globalThis) => {
    const ops = Deno.core.ops;
    const _maskFn = typeof globalThis._maskFunction === "function"
        ? globalThis._maskFunction
        : (fn) => fn;
    const _domInternal = globalThis.__browser_oxide || {};
    const _bo = globalThis._browser_oxide || {};
    const _getNodeId = _domInternal._getNodeId || _bo._getNodeId;
    const _wrapNode = _domInternal._wrapNode || _bo._wrapNode;
    const _rebindNodeId = _domInternal._rebindNodeId;
    const _tagToProto = _domInternal._tagToProto;
    const _notifyMO = _domInternal._notifyMO;

    const _defMethod = (proto, name, fn, enumerable = true) => {
        Object.defineProperty(proto, name, {
            value: _maskFn(fn, name),
            writable: true,
            enumerable,
            configurable: true,
        });
    };

    const _defAccessor = (proto, name, holder, enumerable = true) => {
        const d = Object.getOwnPropertyDescriptor(holder, name);
        const def = { enumerable, configurable: true };
        if (d.get) def.get = _maskFn(d.get, `get ${name}`);
        if (d.set) def.set = _maskFn(d.set, `set ${name}`);
        Object.defineProperty(proto, name, def);
    };

    // ------------------------------------------------------------------
    // 1. History.prototype.scrollRestoration is implemented natively in
    //    `webidl::navigation` (Wave 2).
    // ------------------------------------------------------------------

    // ------------------------------------------------------------------
    // 2. AbstractRange, StaticRange, Range, DOMRectList, Selection, and
    //    window.getSelection() are implemented natively in `webidl::range`
    //    (Wave 3A, [Exposed=Window] only).
    // ------------------------------------------------------------------

    // ------------------------------------------------------------------
    // 3. SVGElement subclass, getBBox(), & SVGTextContentElement metrics
    // ------------------------------------------------------------------
    const _SVG_NS = "http://www.w3.org/2000/svg";
    const _SVG_TAGS = [
        "svg", "g", "text", "tspan", "textpath", "rect", "path", "circle", "ellipse",
        "line", "polygon", "polyline", "defs", "use", "symbol", "clippath", "mask",
        "lineargradient", "radialgradient", "stop", "pattern", "marker", "image",
        "foreignobject", "desc", "metadata", "title", "filter", "fegaussianblur",
    ];

    function _parseNumAttr(el, name, fallback = 0) {
        const raw = el.getAttribute && el.getAttribute(name);
        if (raw == null || raw === "") return fallback;
        const n = parseFloat(raw);
        return Number.isFinite(n) ? n : fallback;
    }

    function _svgFontSize(el) {
        let cur = el;
        for (let depth = 0; cur && depth < 6; depth++) {
            const st = cur.getAttribute && cur.getAttribute("style");
            if (st) {
                const m = /font-size\s*:\s*([\d.]+)/i.exec(st);
                if (m) { const v = parseFloat(m[1]); if (v > 0) return v; }
            }
            const attr = cur.getAttribute && cur.getAttribute("font-size");
            if (attr) { const v = parseFloat(attr); if (v > 0) return v; }
            cur = cur.parentElement;
        }
        return 16;
    }

    function _measureSvgText(str, fontSize) {
        // Deterministic per-character advance width scaled by fontSize (matches
        // proportional Latin/CJK/emoji width ratios so SVG probes see realistic metrics).
        let units = 0;
        for (let i = 0; i < str.length; i++) {
            const c = str.charCodeAt(i);
            if (c === 32) units += 0.28;
            else if (c === 105 || c === 108 || c === 46 || c === 44 || c === 33 || c === 124) units += 0.28;
            else if (c === 109 || c === 119 || c === 77 || c === 87) units += 0.84;
            else if (c > 0x2e7f) units += 1.0;
            else if (c >= 65 && c <= 90) units += 0.68;
            else units += 0.56;
        }
        return Math.round(units * fontSize * 1000) / 1000;
    }

    function _parseCoordListBBox(str) {
        const nums = (str || "").match(/-?(?:\d+\.?\d*|\.\d+)/g);
        if (!nums || nums.length < 2) return null;
        let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
        for (let i = 0; i + 1 < nums.length; i += 2) {
            const x = parseFloat(nums[i]);
            const y = parseFloat(nums[i + 1]);
            if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
            if (x < minX) minX = x;
            if (y < minY) minY = y;
            if (x > maxX) maxX = x;
            if (y > maxY) maxY = y;
        }
        if (!Number.isFinite(minX)) return null;
        return new globalThis.DOMRect(minX, minY, Math.max(0, maxX - minX), Math.max(0, maxY - minY));
    }

    function _computeSvgBBox(el) {
        const tag = (el.localName || el.tagName || "").toLowerCase();
        if (tag === "text" || tag === "tspan" || tag === "textpath") {
            const txt = el.textContent || "";
            const fs = _svgFontSize(el);
            const w = _measureSvgText(txt, fs);
            const h = txt.length > 0 ? Math.round(fs * 1.18 * 1000) / 1000 : 0;
            return new globalThis.DOMRect(_parseNumAttr(el, "x", 0), _parseNumAttr(el, "y", 0) - Math.round(fs * 0.88 * 1000) / 1000, w, h);
        }
        if (tag === "rect" || tag === "image" || tag === "foreignobject") {
            return new globalThis.DOMRect(_parseNumAttr(el, "x", 0), _parseNumAttr(el, "y", 0), _parseNumAttr(el, "width", 0), _parseNumAttr(el, "height", 0));
        }
        if (tag === "circle") {
            const cx = _parseNumAttr(el, "cx", 0), cy = _parseNumAttr(el, "cy", 0), r = _parseNumAttr(el, "r", 0);
            return new globalThis.DOMRect(cx - r, cy - r, r * 2, r * 2);
        }
        if (tag === "ellipse") {
            const cx = _parseNumAttr(el, "cx", 0), cy = _parseNumAttr(el, "cy", 0);
            const rx = _parseNumAttr(el, "rx", 0), ry = _parseNumAttr(el, "ry", 0);
            return new globalThis.DOMRect(cx - rx, cy - ry, rx * 2, ry * 2);
        }
        if (tag === "line") {
            const x1 = _parseNumAttr(el, "x1", 0), y1 = _parseNumAttr(el, "y1", 0);
            const x2 = _parseNumAttr(el, "x2", 0), y2 = _parseNumAttr(el, "y2", 0);
            return new globalThis.DOMRect(Math.min(x1, x2), Math.min(y1, y2), Math.abs(x2 - x1), Math.abs(y2 - y1));
        }
        if (tag === "path" || tag === "polygon" || tag === "polyline") {
            const parsed = _parseCoordListBBox(el.getAttribute(tag === "path" ? "d" : "points"));
            if (parsed && (parsed.width > 0 || parsed.height > 0)) return parsed;
        }
        if (el.children && el.children.length > 0) {
            let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
            for (let i = 0; i < el.children.length; i++) {
                const c = el.children[i];
                const b = typeof c.getBBox === "function" ? c.getBBox() : _computeSvgBBox(c);
                if (b && (b.width > 0 || b.height > 0)) {
                    if (b.x < minX) minX = b.x;
                    if (b.y < minY) minY = b.y;
                    if (b.x + b.width > maxX) maxX = b.x + b.width;
                    if (b.y + b.height > maxY) maxY = b.y + b.height;
                }
            }
            if (Number.isFinite(minX)) {
                return new globalThis.DOMRect(minX, minY, maxX - minX, maxY - minY);
            }
        }
        const layout = _rectForElement(el);
        if (layout && (layout.width > 0 || layout.height > 0)) return layout;
        if (tag === "svg") {
            const vb = (el.getAttribute && el.getAttribute("viewBox")) || "";
            const parts = vb.trim().split(/[\s,]+/).map(Number);
            if (parts.length === 4 && parts.every(Number.isFinite)) {
                return new globalThis.DOMRect(parts[0], parts[1], parts[2], parts[3]);
            }
            return new globalThis.DOMRect(0, 0, _parseNumAttr(el, "width", 300), _parseNumAttr(el, "height", 150));
        }
        return new globalThis.DOMRect(0, 0, 0, 0);
    }

    if (typeof globalThis.Element === "function") {
        let SVGElementCtor = globalThis.SVGElement;
        if (!SVGElementCtor || SVGElementCtor === globalThis.Element) {
            class SVGElement extends globalThis.Element {}
            Object.defineProperty(SVGElement.prototype, Symbol.toStringTag, {
                value: "SVGElement",
                configurable: true,
            });
            _maskFn(SVGElement, "SVGElement");
            const prevSvg = Object.getOwnPropertyDescriptor(globalThis, "SVGElement");
            Object.defineProperty(globalThis, "SVGElement", {
                value: SVGElement,
                writable: true,
                enumerable: prevSvg ? prevSvg.enumerable : false,
                configurable: true,
            });
            SVGElementCtor = SVGElement;
        }
        const svgProto = SVGElementCtor.prototype;
        const svgApi = {
            getBBox() { return _computeSvgBBox(this); },
            getComputedTextLength() { return _measureSvgText(this.textContent || "", _svgFontSize(this)); },
            getSubStringLength(charnum = 0, nchars = 0) {
                const txt = this.textContent || "";
                const start = Math.max(0, charnum | 0);
                const count = Math.max(0, nchars | 0);
                if (start > txt.length) throw new DOMException("Index out of range.", "IndexSizeError");
                return _measureSvgText(txt.slice(start, start + count), _svgFontSize(this));
            },
            getNumberOfChars() { return (this.textContent || "").length; },
            getExtentOfChar(charnum = 0) {
                const txt = this.textContent || "";
                const idx = charnum | 0;
                if (idx < 0 || idx >= txt.length) throw new DOMException("Index out of range.", "IndexSizeError");
                const fs = _svgFontSize(this);
                const x = _parseNumAttr(this, "x", 0) + _measureSvgText(txt.slice(0, idx), fs);
                const w = _measureSvgText(txt[idx], fs);
                return new globalThis.DOMRect(x, _parseNumAttr(this, "y", 0) - Math.round(fs * 0.88 * 1000) / 1000, w, Math.round(fs * 1.18 * 1000) / 1000);
            },
        };
        for (const name of Object.keys(svgApi)) _defMethod(svgProto, name, svgApi[name]);

        for (const iface of ["SVGGraphicsElement", "SVGSVGElement", "SVGGElement", "SVGGeometryElement", "SVGTextContentElement", "SVGTextPositioningElement", "SVGTextElement", "SVGTSpanElement", "SVGRectElement", "SVGPathElement", "SVGCircleElement"]) {
            const ctor = globalThis[iface];
            if (typeof ctor === "function" && ctor.prototype && Object.getPrototypeOf(ctor.prototype) === Object.prototype) {
                Object.setPrototypeOf(ctor.prototype, svgProto);
            }
        }
        if (_tagToProto) {
            for (const tag of _SVG_TAGS) {
                if (tag !== "title") _tagToProto[tag] = svgProto;
            }
        }
        if (typeof globalThis.Document === "function") {
            const docProto = globalThis.Document.prototype;
            const origCreateNS = docProto.createElementNS;
            _defMethod(docProto, "createElementNS", ({
                createElementNS(ns, tag) {
                    const el = origCreateNS.call(this, ns, tag);
                    if (ns === _SVG_NS && el && Object.getPrototypeOf(el) !== svgProto) {
                        Object.setPrototypeOf(el, svgProto);
                    }
                    return el;
                },
            }).createElementNS);
        }
    }

    // ------------------------------------------------------------------
    // 4. CharacterData, genuine Comment, Text mutation & importNode/cloneNode
    // ------------------------------------------------------------------
    const _commentDataMap = new WeakMap();
    let _emptyCommentId = -1;
    let _commentHostId = -1;

    const _RE_UNSAFE_COMMENT = /^(?:>|->)|--!?>|<!-$/;

    function _createRustCommentId(text) {
        const str = String(text);
        if (_commentHostId === -1 || ops.op_dom_get_node_type(_commentHostId) !== 1) {
            _commentHostId = ops.op_dom_create_element("div");
            _emptyCommentId = -1;
        }
        // Empty comments and strings with HTML5 comment-closing syntax use a clean
        // <!----> Rust Comment node (with exact text preserved in _commentDataMap)
        // so innerHTML parsing can never terminate the comment early into stray nodes.
        if (str === "" || _RE_UNSAFE_COMMENT.test(str)) {
            if (_emptyCommentId === -1 || ops.op_dom_get_node_type(_emptyCommentId) !== 8) {
                ops.op_dom_set_inner_html(_commentHostId, "<!---->");
                const kids = ops.op_dom_get_children(_commentHostId);
                if (kids.length > 0 && ops.op_dom_get_node_type(kids[0]) === 8) {
                    _emptyCommentId = kids[0];
                    ops.op_dom_remove_child(_commentHostId, _emptyCommentId);
                }
            }
            if (_emptyCommentId !== -1) return ops.op_dom_clone_node(_emptyCommentId, false);
        }
        ops.op_dom_set_inner_html(_commentHostId, "<!--" + str + "-->");
        const kids = ops.op_dom_get_children(_commentHostId);
        if (kids.length > 0) {
            const cid = kids[0];
            ops.op_dom_remove_child(_commentHostId, cid);
            return cid;
        }
        return ops.op_dom_create_text_node("");
    }

    function _readCommentData(node) {
        const cached = _commentDataMap.get(node);
        if (cached !== undefined) return cached;
        const raw = ops.op_dom_get_outer_html(_getNodeId(node)) || "";
        const val = (raw.startsWith("<!--") && raw.endsWith("-->")) ? raw.slice(4, -3) : "";
        _commentDataMap.set(node, val);
        return val;
    }

    function _swapLeafNode(node, newId) {
        const oldId = _getNodeId(node);
        if (oldId === -1 || typeof _rebindNodeId !== "function") return;
        const parentId = ops.op_dom_get_parent(oldId);
        if (parentId !== -1 && parentId !== null) {
            ops.op_dom_insert_before(parentId, newId, oldId);
            ops.op_dom_remove_child(parentId, oldId);
        }
        _rebindNodeId(node, oldId, newId);
    }

    function _setCharacterData(node, val) {
        const str = val === null || val === undefined ? "" : String(val);
        const nt = node.nodeType;
        if (nt === 3) {
            const oldVal = ops.op_dom_get_text_content(_getNodeId(node));
            _swapLeafNode(node, ops.op_dom_create_text_node(str));
            if (typeof _notifyMO === "function") {
                _notifyMO("characterData", _getNodeId(node), { target: node, oldValue: oldVal });
            }
        } else if (nt === 8) {
            const oldVal = _readCommentData(node);
            _commentDataMap.set(node, str);
            _swapLeafNode(node, _createRustCommentId(str));
            if (typeof _notifyMO === "function") {
                _notifyMO("characterData", _getNodeId(node), { target: node, oldValue: oldVal });
            }
        }
    }

    if (typeof globalThis.Node === "function" && typeof globalThis.Element === "function") {
        const nodeProto = globalThis.Node.prototype;
        const elProto = globalThis.Element.prototype;
        const charProto = globalThis.CharacterData && globalThis.CharacterData.prototype;
        if (charProto) {
            if (Object.getPrototypeOf(charProto) === Object.prototype) {
                Object.setPrototypeOf(charProto, nodeProto);
            }
            if (globalThis.Text && Object.getPrototypeOf(globalThis.Text.prototype) === nodeProto) {
                Object.setPrototypeOf(globalThis.Text.prototype, charProto);
            }
            if (globalThis.Comment && Object.getPrototypeOf(globalThis.Comment.prototype) === nodeProto) {
                Object.setPrototypeOf(globalThis.Comment.prototype, charProto);
            }
            // Install ChildNode & NonDocumentTypeChildNode mixins (Svelte 5 comment/text anchors!)
            for (const prop of ["before", "after", "remove", "replaceWith", "nextElementSibling", "previousElementSibling"]) {
                if (!Object.getOwnPropertyDescriptor(charProto, prop)) {
                    const d = Object.getOwnPropertyDescriptor(elProto, prop);
                    if (d) Object.defineProperty(charProto, prop, d);
                }
            }
            _defAccessor(charProto, "data", {
                get data() { return this.nodeType === 8 ? _readCommentData(this) : ops.op_dom_get_text_content(_getNodeId(this)); },
                set data(val) { _setCharacterData(this, val); },
            }, true);
            _defAccessor(charProto, "length", { get length() { return this.data.length; } }, true);
            const cdMethods = {
                substringData(offset, count) { return this.data.substr(offset | 0, count | 0); },
                appendData(str) { this.data = this.data + String(str); },
                insertData(offset, str) {
                    const d = this.data, o = Math.max(0, Math.min(d.length, offset | 0));
                    this.data = d.slice(0, o) + String(str) + d.slice(o);
                },
                deleteData(offset, count) {
                    const d = this.data, o = Math.max(0, Math.min(d.length, offset | 0));
                    this.data = d.slice(0, o) + d.slice(o + Math.max(0, count | 0));
                },
                replaceData(offset, count, str) {
                    const d = this.data, o = Math.max(0, Math.min(d.length, offset | 0));
                    this.data = d.slice(0, o) + String(str) + d.slice(o + Math.max(0, count | 0));
                },
            };
            for (const name of Object.keys(cdMethods)) _defMethod(charProto, name, cdMethods[name]);
        }

        // Remove Text/Comment own data accessors that called stale op_dom_set_text_content
        if (globalThis.Text) delete globalThis.Text.prototype.data;
        if (globalThis.Comment) delete globalThis.Comment.prototype.data;

        // Route nodeValue and textContent on Text & Comment through real leaf mutation
        const origTextDesc = Object.getOwnPropertyDescriptor(nodeProto, "textContent");
        _defAccessor(nodeProto, "nodeValue", {
            get nodeValue() {
                const nt = this.nodeType;
                if (nt === 3) return ops.op_dom_get_text_content(_getNodeId(this));
                if (nt === 8) return _readCommentData(this);
                return null;
            },
            set nodeValue(val) {
                const nt = this.nodeType;
                if (nt === 3 || nt === 8) _setCharacterData(this, val);
            },
        }, true);
        _defAccessor(nodeProto, "textContent", {
            get textContent() {
                if (this.nodeType === 8) return _readCommentData(this);
                return origTextDesc && origTextDesc.get ? origTextDesc.get.call(this) : "";
            },
            set textContent(val) {
                const nt = this.nodeType;
                if (nt === 3 || nt === 8) { _setCharacterData(this, val); return; }
                if (origTextDesc && origTextDesc.set) origTextDesc.set.call(this, val === null ? "" : String(val));
            },
        }, true);

        // Deep cloneNode / importNode: also clone detached .content of nested <template>s
        const rawCloneNode = nodeProto.cloneNode;
        const _syncNestedTemplates = (srcNode, dstNode) => {
            if (typeof _bo.__cloneTemplateContent !== "function") return;
            const srcKids = ops.op_dom_get_children(_getNodeId(srcNode));
            const dstKids = ops.op_dom_get_children(_getNodeId(dstNode));
            const count = Math.min(srcKids.length, dstKids.length);
            for (let i = 0; i < count; i++) {
                if (ops.op_dom_get_node_type(srcKids[i]) === 1) {
                    const sEl = _wrapNode(srcKids[i]);
                    const dEl = _wrapNode(dstKids[i]);
                    if (ops.op_dom_get_tag_name(srcKids[i]).toLowerCase() === "template") {
                        _bo.__cloneTemplateContent(sEl, dEl);
                    } else {
                        _syncNestedTemplates(sEl, dEl);
                    }
                }
            }
        };
        _defMethod(nodeProto, "cloneNode", ({
            cloneNode(deep = false) {
                const cloned = rawCloneNode.call(this, !!deep);
                if (cloned && this.nodeType === 8 && _commentDataMap.has(this)) {
                    _commentDataMap.set(cloned, _commentDataMap.get(this));
                }
                if (deep && cloned) _syncNestedTemplates(this, cloned);
                return cloned;
            },
        }).cloneNode);

        if (typeof globalThis.Document === "function") {
            const docProto = globalThis.Document.prototype;
            _defMethod(docProto, "createComment", ({
                createComment(text = "") {
                    const str = String(text);
                    const node = _wrapNode(_createRustCommentId(str));
                    if (node) _commentDataMap.set(node, str);
                    return node;
                },
            }).createComment);
            _defMethod(docProto, "importNode", ({
                importNode(node, deep = false) {
                    if (!node || typeof node.cloneNode !== "function") {
                        throw new TypeError("Failed to execute 'importNode' on 'Document': parameter 1 is not of type 'Node'.");
                    }
                    return node.cloneNode(Boolean(deep));
                },
            }).importNode);
        }
    }

    _bo.__resetSpaDomExtras = function __resetSpaDomExtras() {
        _scrollRestoration = "auto";
        _emptyCommentId = -1;
        _commentHostId = -1;
    };
})(globalThis);
