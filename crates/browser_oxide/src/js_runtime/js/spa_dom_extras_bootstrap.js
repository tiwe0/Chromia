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
    // 1. History.prototype.scrollRestoration (WHATWG HTML §7.4.2.1)
    // ------------------------------------------------------------------
    let _scrollRestoration = "auto";
    if (typeof globalThis.History === "function") {
        const histProto = globalThis.History.prototype;
        const prev = Object.getOwnPropertyDescriptor(histProto, "scrollRestoration");
        _defAccessor(histProto, "scrollRestoration", {
            get scrollRestoration() { return _scrollRestoration; },
            set scrollRestoration(val) {
                const s = String(val);
                if (s === "auto" || s === "manual") _scrollRestoration = s;
            },
        }, prev ? prev.enumerable : false);
    }

    // ------------------------------------------------------------------
    // 2. Range.prototype selection, cloning & DOMRects (W3C DOM §5.5)
    // ------------------------------------------------------------------
    const _rangeSelected = new WeakMap();

    function _childIndex(node) {
        let idx = 0;
        let cur = node && node.previousSibling;
        while (cur) { idx++; cur = cur.previousSibling; }
        return idx;
    }

    function _nodeLength(node) {
        if (!node) return 0;
        if (node.nodeType === 3 || node.nodeType === 8) return (node.data || "").length;
        return node.childNodes ? node.childNodes.length : 0;
    }

    function _makeRectList(rects) {
        const list = rects.slice();
        Object.defineProperty(list, "item", {
            value: _maskFn(({ item(i) { return list[i | 0] || null; } }).item, "item"),
            writable: true,
            enumerable: false,
            configurable: true,
        });
        try {
            Object.defineProperty(list, Symbol.toStringTag, {
                value: "DOMRectList",
                configurable: true,
            });
        } catch (_) {}
        return list;
    }

    function _rectForElement(el) {
        if (!el || typeof el.getBoundingClientRect !== "function") return null;
        try {
            const r = el.getBoundingClientRect();
            return new globalThis.DOMRect(r.x || 0, r.y || 0, r.width || 0, r.height || 0);
        } catch (_) {
            return null;
        }
    }

    function _collectRangeRects(range) {
        const rects = [];
        const sel = _rangeSelected.get(range);
        if (sel) {
            if (sel.nodeType === 1) {
                const r = _rectForElement(sel);
                if (r) rects.push(r);
                return rects;
            }
            if (sel.nodeType === 3 && sel.parentElement) {
                const r = _rectForElement(sel.parentElement);
                if (r) rects.push(r);
                return rects;
            }
        }
        const sc = range.startContainer;
        const ec = range.endContainer;
        if (!sc) return rects;
        if (sc.nodeType === 3) {
            const r = _rectForElement(sc.parentElement);
            if (r) rects.push(r);
            return rects;
        }
        if (sc === ec && sc.childNodes) {
            const start = Math.max(0, range.startOffset | 0);
            const end = Math.min(sc.childNodes.length, range.endOffset | 0);
            for (let i = start; i < end; i++) {
                const n = sc.childNodes[i];
                const r = n.nodeType === 1 ? _rectForElement(n)
                    : (n.nodeType === 3 ? _rectForElement(n.parentElement) : null);
                if (r) rects.push(r);
            }
            if (rects.length > 0) return rects;
        }
        if (sc.nodeType === 1) {
            const r = _rectForElement(sc);
            if (r) rects.push(r);
        }
        return rects;
    }

    if (typeof globalThis.Range === "function") {
        const RangeCtor = globalThis.Range;
        const rangeProto = RangeCtor.prototype;
        for (const [k, v] of [["START_TO_START", 0], ["START_TO_END", 1], ["END_TO_END", 2], ["END_TO_START", 3]]) {
            if (!(k in RangeCtor)) {
                Object.defineProperty(RangeCtor, k, { value: v, enumerable: true, configurable: true });
                Object.defineProperty(rangeProto, k, { value: v, enumerable: true, configurable: true });
            }
        }
        const rangeApi = {
            setStart(node, offset) {
                this.startContainer = node;
                this.startOffset = offset | 0;
                if (!this.endContainer) {
                    this.endContainer = node;
                    this.endOffset = this.startOffset;
                }
                this.commonAncestorContainer = node;
                this.collapsed = this.startContainer === this.endContainer && this.startOffset === this.endOffset;
                _rangeSelected.delete(this);
            },
            setEnd(node, offset) {
                this.endContainer = node;
                this.endOffset = offset | 0;
                if (!this.startContainer) {
                    this.startContainer = node;
                    this.startOffset = this.endOffset;
                }
                this.commonAncestorContainer = this.startContainer === node ? node : (node && node.parentNode) || this.startContainer;
                this.collapsed = this.startContainer === this.endContainer && this.startOffset === this.endOffset;
                _rangeSelected.delete(this);
            },
            setStartBefore(node) { this.setStart(node.parentNode || node, _childIndex(node)); },
            setStartAfter(node) { this.setStart(node.parentNode || node, _childIndex(node) + 1); },
            setEndBefore(node) { this.setEnd(node.parentNode || node, _childIndex(node)); },
            setEndAfter(node) { this.setEnd(node.parentNode || node, _childIndex(node) + 1); },
            selectNode(node) {
                if (!node) throw new TypeError("Failed to execute 'selectNode' on 'Range': parameter 1 is not of type 'Node'.");
                const parent = node.parentNode;
                const idx = parent ? _childIndex(node) : 0;
                this.startContainer = parent || node;
                this.endContainer = parent || node;
                this.startOffset = idx;
                this.endOffset = idx + 1;
                this.commonAncestorContainer = parent || node;
                this.collapsed = false;
                _rangeSelected.set(this, node);
            },
            selectNodeContents(node) {
                if (!node) throw new TypeError("Failed to execute 'selectNodeContents' on 'Range': parameter 1 is not of type 'Node'.");
                const len = _nodeLength(node);
                this.startContainer = node;
                this.endContainer = node;
                this.startOffset = 0;
                this.endOffset = len;
                this.commonAncestorContainer = node;
                this.collapsed = len === 0;
                _rangeSelected.set(this, node);
            },
            collapse(toStart = false) {
                if (toStart) {
                    this.endContainer = this.startContainer;
                    this.endOffset = this.startOffset;
                } else {
                    this.startContainer = this.endContainer;
                    this.startOffset = this.endOffset;
                }
                this.collapsed = true;
                _rangeSelected.delete(this);
            },
            cloneRange() {
                const r = new RangeCtor();
                r.startContainer = this.startContainer;
                r.startOffset = this.startOffset;
                r.endContainer = this.endContainer;
                r.endOffset = this.endOffset;
                r.collapsed = this.collapsed;
                r.commonAncestorContainer = this.commonAncestorContainer;
                const sel = _rangeSelected.get(this);
                if (sel) _rangeSelected.set(r, sel);
                return r;
            },
            cloneContents() {
                const frag = globalThis.document.createDocumentFragment();
                const sel = _rangeSelected.get(this);
                if (sel) {
                    if (this.startContainer === sel) {
                        const kids = sel.childNodes;
                        for (let i = 0; i < kids.length; i++) frag.appendChild(kids[i].cloneNode(true));
                    } else {
                        frag.appendChild(sel.cloneNode(true));
                    }
                    return frag;
                }
                const sc = this.startContainer;
                if (sc && sc === this.endContainer) {
                    if (sc.nodeType === 3) {
                        const slice = (sc.data || "").slice(this.startOffset, this.endOffset);
                        if (slice) frag.appendChild(globalThis.document.createTextNode(slice));
                    } else if (sc.childNodes) {
                        const end = Math.min(sc.childNodes.length, this.endOffset | 0);
                        for (let i = Math.max(0, this.startOffset | 0); i < end; i++) {
                            frag.appendChild(sc.childNodes[i].cloneNode(true));
                        }
                    }
                }
                return frag;
            },
            deleteContents() {
                const sel = _rangeSelected.get(this);
                if (sel && sel.parentNode && this.startContainer !== sel) {
                    sel.parentNode.removeChild(sel);
                } else if (sel && this.startContainer === sel) {
                    while (sel.firstChild) sel.removeChild(sel.firstChild);
                } else if (this.startContainer && this.startContainer === this.endContainer) {
                    const sc = this.startContainer;
                    const start = Math.max(0, this.startOffset | 0);
                    if (sc.nodeType === 3) {
                        const end = Math.min((sc.data || "").length, this.endOffset | 0);
                        if (end > start && typeof sc.deleteData === "function") sc.deleteData(start, end - start);
                    } else if (sc.childNodes) {
                        const end = Math.min(sc.childNodes.length, this.endOffset | 0);
                        const toRemove = [];
                        for (let i = start; i < end; i++) toRemove.push(sc.childNodes[i]);
                        for (let i = 0; i < toRemove.length; i++) sc.removeChild(toRemove[i]);
                    }
                }
                this.collapse(true);
            },
            extractContents() {
                const frag = this.cloneContents();
                this.deleteContents();
                return frag;
            },
            insertNode(node) {
                const sc = this.startContainer;
                if (!sc || !node) return;
                if (sc.nodeType === 3 && sc.parentNode) {
                    sc.parentNode.insertBefore(node, sc);
                } else if (sc.childNodes) {
                    const ref = sc.childNodes[this.startOffset] || null;
                    sc.insertBefore(node, ref);
                }
            },
            getClientRects() {
                return _makeRectList(_collectRangeRects(this));
            },
            getBoundingClientRect() {
                const rects = _collectRangeRects(this);
                if (rects.length === 0) return new globalThis.DOMRect(0, 0, 0, 0);
                let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
                for (let i = 0; i < rects.length; i++) {
                    const r = rects[i];
                    if (r.left < minX) minX = r.left;
                    if (r.top < minY) minY = r.top;
                    if (r.right > maxX) maxX = r.right;
                    if (r.bottom > maxY) maxY = r.bottom;
                }
                return new globalThis.DOMRect(minX, minY, Math.max(0, maxX - minX), Math.max(0, maxY - minY));
            },
            toString() {
                const sel = _rangeSelected.get(this);
                if (sel) return sel.textContent || "";
                const sc = this.startContainer;
                if (sc && sc === this.endContainer && sc.nodeType === 3) {
                    return (sc.data || "").slice(this.startOffset, this.endOffset);
                }
                return this.cloneContents().textContent || "";
            },
        };
        for (const name of Object.keys(rangeApi)) _defMethod(rangeProto, name, rangeApi[name]);
    }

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
            _swapLeafNode(node, ops.op_dom_create_text_node(str));
        } else if (nt === 8) {
            _commentDataMap.set(node, str);
            _swapLeafNode(node, _createRustCommentId(str));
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
