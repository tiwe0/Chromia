((globalThis) => {
    const ops = Deno.core.ops;

    // -- Canvas-based font detection support -----------------------------
    // Some scripts detect installed fonts
    // by comparing measureText widths across candidate families: if
    // measureText("...", "Arial") differs from measureText("...", "sans-serif")
    // the family is reported as installed. Our font_database.rs aliases
    // every Chrome-on-OS family to bundled Liberation Sans/Serif/Mono,
    // so without this shim every probe collapses to identical widths and
    // the sensor reports `fonts=null`. Inject a deterministic, sub-pixel
    // family-derived delta so distinct family names produce distinct
    // widths — exactly what real Chrome does naturally because each face
    // ships with its own metrics.
    const _fontProbeFnvHash = (str) => {
        let h = 2166136261 >>> 0;
        for (let i = 0; i < str.length; i++) {
            h ^= str.charCodeAt(i);
            h = (h + ((h << 1) + (h << 4) + (h << 7) + (h << 8) + (h << 24))) >>> 0;
        }
        return h;
    };
    // Mirror the fonts present on Chrome for each OS — keep in sync with
    // `window_bootstrap.js` `Font enumeration spoofing` block.
    const _FONT_LIST_BY_OS = {
        "Windows": new Set([
            "arial","arial black","calibri","cambria","comic sans ms","consolas",
            "courier new","georgia","impact","lucida console","segoe ui","tahoma",
            "times new roman","trebuchet ms","verdana",
        ]),
        "macOS": new Set([
            "arial","arial black","courier new","georgia","helvetica",
            "helvetica neue","lucida grande","menlo","monaco","sf pro",
            "times new roman","trebuchet ms","verdana",
        ]),
        "Linux": new Set([
            "arial","courier new","dejavu sans","dejavu sans mono","dejavu serif",
            "liberation mono","liberation sans","liberation serif","noto sans",
            "times new roman","ubuntu","verdana",
        ]),
    };
    const _resolveInstalledFonts = () => {
        const os = _getOsName();
        return _FONT_LIST_BY_OS[os] || _FONT_LIST_BY_OS["Linux"];
    };
    const _getOsName = () => {
        try {
            const has = ops.op_has_stealth_profile && ops.op_has_stealth_profile();
            return has ? (ops.op_get_profile_value("os_name") || "Linux") : "Linux";
        } catch (_e) {
            return "Linux";
        }
    };
    let _canvasSeedCache = null;
    const _getCanvasSeed = () => {
        if (_canvasSeedCache !== null) return _canvasSeedCache;
        try {
            const has = ops.op_has_stealth_profile && ops.op_has_stealth_profile();
            const raw = has ? ops.op_get_profile_value("canvas_seed") : "0";
            _canvasSeedCache = BigInt(raw || "0");
        } catch (_e) {
            _canvasSeedCache = 0n;
        }
        return _canvasSeedCache;
    };
    const _GENERIC_FAMILIES = new Set(["sans-serif","serif","monospace","cursive","fantasy","system-ui","ui-sans-serif","ui-serif","ui-monospace"]);
    const _primaryFontFamily = (fontStr) => {
        if (!fontStr) return null;
        // Strip CSS font shorthand prefix (style/variant/weight/stretch/size/line-height).
        // The family list is everything after the last whitespace following the size token.
        const sizeMatch = fontStr.match(/(\d+(?:\.\d+)?)(px|pt|em|rem|%|vh|vw)\s+(.+)$/);
        const familyList = sizeMatch ? sizeMatch[3] : fontStr;
        const first = familyList.split(",")[0] || "";
        return first.replace(/["']/g, "").trim().toLowerCase();
    };
    // 0.0 .. ~3.5 px deterministic delta. Sub-character-width so layout
    // stays stable, large enough to clear 1e-3 fingerprint comparisons.
    const _fontFamilyWidthDelta = (family) => {
        if (!family) return 0;
        if (_GENERIC_FAMILIES.has(family)) return 0; // generics are baselines
        if (!_resolveInstalledFonts().has(family)) return 0; // not installed on this OS
        const h = _fontProbeFnvHash(family);
        return (h % 7000) / 2000; // 0.0 .. 3.5 px
    };

    // Parse CSS color to [r, g, b, a]
    function _parseColor(str) {
        const named = { red:[255,0,0,255], green:[0,128,0,255], blue:[0,0,255,255],
            black:[0,0,0,255], white:[255,255,255,255], yellow:[255,255,0,255],
            cyan:[0,255,255,255], magenta:[255,0,255,255], transparent:[0,0,0,0] };
        if (named[str]) return named[str];
        if (str.startsWith('#')) {
            const h = str.slice(1);
            if (h.length === 3) return [parseInt(h[0]+h[0],16), parseInt(h[1]+h[1],16), parseInt(h[2]+h[2],16), 255];
            if (h.length === 6) return [parseInt(h.slice(0,2),16), parseInt(h.slice(2,4),16), parseInt(h.slice(4,6),16), 255];
        }
        const m = str.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)/);
        if (m) return [+m[1], +m[2], +m[3], m[4] !== undefined ? Math.round(+m[4]*255) : 255];
        return [0, 0, 0, 255];
    }

    class ImageData {
        constructor(data, width, height) {
            if (arguments.length === 2) {
                // constructor(width, height)
                height = width;
                width = data;
                data = new Uint8ClampedArray(width * height * 4);
            }
            this.data = data;
            this.width = width;
            this.height = height;
        }
    }
    globalThis.ImageData = ImageData;
    _maskFunction(ImageData, 'ImageData');

    const _ctxCanvas = new WeakMap();
    const _ensureCanvasId = (c) => c._canvasId || (c._canvasId = ops.op_canvas_create(
        (c.getAttribute ? parseInt(c.getAttribute("width")) : c.width) || 300,
        (c.getAttribute ? parseInt(c.getAttribute("height")) : c.height) || 150,
        _getOsName(), _getCanvasSeed()));
    class CanvasRenderingContext2D {
        #rawId;
        #m = [1, 0, 0, 1, 0, 0];
        #dash = [];
        #dashOffset = 0;
        #stack = [];
        #fill = "#000000";
        #stroke = "#000000";
        #lw = 1;
        #alpha = 1;
        #resetState() {
            this.#m = [1, 0, 0, 1, 0, 0]; this.#dash = []; this.#dashOffset = 0;
            this.#stack = []; this.#fill = "#000000"; this.#stroke = "#000000";
            this.#lw = 1; this.#alpha = 1; this._font = "10px sans-serif";
        }
        get #id() {
            const c = _ctxCanvas.get(this);
            if (!c) return this.#rawId;
            if (!c._canvasId) this.#resetState();
            return _ensureCanvasId(c);
        }
        constructor(id, canvas = null) { this.#rawId = id; _ctxCanvas.set(this, canvas); }

        // Style
        get fillStyle() { void this.#id; return this.#fill; }
        set fillStyle(v) {
            const id = this.#id;
            if (v && typeof v === "object" && v._type) {
                // Gradient object
                const stops = (v._stops || []).map(s => { const c = _parseColor(s.color); return [s.offset, c[0], c[1], c[2], c[3]]; });
                const coords = v._type === "linear" ? [v._x0, v._y0, v._x1, v._y1] : [v._x0, v._y0, v._r0, v._x1, v._y1, v._r1];
                this.#fill = v;
                ops.op_canvas_set_fill_gradient(id, v._type, JSON.stringify({ coords, stops }));
            } else {
                this.#fill = String(v);
                ops.op_canvas_set_fill_style(id, this.#fill);
            }
        }
        get strokeStyle() { void this.#id; return this.#stroke; }
        set strokeStyle(v) { const id = this.#id; this.#stroke = (v && typeof v === "object") ? v : String(v); ops.op_canvas_set_stroke_style(id, String(v)); }
        get lineWidth() { void this.#id; return this.#lw; }
        set lineWidth(v) { const id = this.#id, n = +v; if (Number.isFinite(n) && n > 0) { this.#lw = n; ops.op_canvas_set_line_width(id, n); } }
        get globalAlpha() { void this.#id; return this.#alpha; }
        set globalAlpha(v) { const id = this.#id, n = +v; if (Number.isFinite(n) && n >= 0 && n <= 1) { this.#alpha = n; ops.op_canvas_set_global_alpha(id, n); } }
        set font(v) { const id = this.#id; this._font = String(v); ops.op_canvas_set_font(id, this._font); }
        get font() { void this.#id; return this._font || "10px sans-serif"; }
        setLineDash(segments) {
            void this.#id;
            if (arguments.length < 1) throw new TypeError("Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': 1 argument required, but only 0 present.");
            if (segments == null || typeof segments[Symbol.iterator] !== "function") {
                throw new TypeError("Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': The provided value cannot be converted to a sequence.");
            }
            const out = [];
            for (const raw of segments) {
                const n = Number(raw);
                if (!Number.isFinite(n) || n < 0) return;
                out.push(n === 0 ? 0 : n);
            }
            this.#dash = (out.length & 1) ? out.concat(out) : out;
        }
        getLineDash() { void this.#id; return this.#dash.slice(); }
        get lineDashOffset() { void this.#id; return this.#dashOffset; }
        set lineDashOffset(v) { void this.#id; const n = Number(v); if (Number.isFinite(n)) this.#dashOffset = n; }

        // Rectangles
        fillRect(x, y, w, h) { ops.op_canvas_fill_rect(this.#id, x, y, w, h); }
        strokeRect(x, y, w, h) { ops.op_canvas_stroke_rect(this.#id, x, y, w, h); }
        clearRect(x, y, w, h) { ops.op_canvas_clear_rect(this.#id, x, y, w, h); }

        // Path
        beginPath() { ops.op_canvas_begin_path(this.#id); }
        moveTo(x, y) { ops.op_canvas_move_to(this.#id, x, y); }
        lineTo(x, y) { ops.op_canvas_line_to(this.#id, x, y); }
        fill() { ops.op_canvas_fill(this.#id); }
        stroke() { ops.op_canvas_stroke(this.#id); }
        closePath() { ops.op_canvas_close_path(this.#id); }
        arc(x, y, r, startAngle, endAngle, counterclockwise) { ops.op_canvas_arc(this.#id, x, y, r, startAngle, endAngle, !!counterclockwise); }
        arcTo(x1, y1, x2, y2, r) { ops.op_canvas_arc_to(this.#id, x1, y1, x2, y2, r); }
        bezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y) { ops.op_canvas_bezier_curve_to(this.#id, cp1x, cp1y, cp2x, cp2y, x, y); }
        quadraticCurveTo(cpx, cpy, x, y) { ops.op_canvas_quadratic_curve_to(this.#id, cpx, cpy, x, y); }
        ellipse(x, y, rx, ry, rotation, startAngle, endAngle, counterclockwise) { ops.op_canvas_ellipse(this.#id, x, y, rx, ry, rotation, startAngle, endAngle, !!counterclockwise); }
        rect(x, y, w, h) { this.moveTo(x,y); this.lineTo(x+w,y); this.lineTo(x+w,y+h); this.lineTo(x,y+h); this.closePath(); }
        roundRect(x, y, w, h, radii = 0) {
            void this.#id;
            if (arguments.length < 4) throw new TypeError("Failed to execute 'roundRect' on 'CanvasRenderingContext2D': 4 arguments required.");
            const parseR = (r) => {
                const p = (typeof r === "object" && r !== null) ? { x: Number(r.x ?? 0), y: Number(r.y ?? 0) } : { x: Number(r), y: Number(r) };
                if (!Number.isFinite(p.x) || !Number.isFinite(p.y)) return null;
                if (p.x < 0 || p.y < 0) throw new RangeError("Failed to execute 'roundRect' on 'CanvasRenderingContext2D': Radius value is negative.");
                return (p.x === 0 || p.y === 0) ? { x: 0, y: 0 } : p;
            };
            let list;
            if (typeof radii === "object" && radii !== null && typeof radii[Symbol.iterator] === "function") {
                const raw = Array.from(radii);
                if (raw.length < 1 || raw.length > 4) throw new RangeError("Failed to execute 'roundRect' on 'CanvasRenderingContext2D': Between one and four radii are necessary.");
                list = raw.map(parseR);
                if (list.some(v => !v)) return;
            } else {
                const one = parseR(radii);
                if (!one) return;
                list = [one];
            }
            x = +x; y = +y; w = +w; h = +h;
            if (![x, y, w, h].every(Number.isFinite)) return;
            let [tl, tr, br, bl] = (list.length === 1 ? [list[0], list[0], list[0], list[0]]
                : list.length === 2 ? [list[0], list[1], list[0], list[1]]
                : list.length === 3 ? [list[0], list[1], list[2], list[1]] : list).map(p => ({ x: p.x, y: p.y }));
            if (w < 0) { x += w; w = -w; [tl, tr, br, bl] = [tr, tl, bl, br]; }
            if (h < 0) { y += h; h = -h; [tl, tr, br, bl] = [bl, br, tr, tl]; }
            const s = Math.min(1,
                tl.x + tr.x > w ? w / (tl.x + tr.x) : 1, bl.x + br.x > w ? w / (bl.x + br.x) : 1,
                tl.y + bl.y > h ? h / (tl.y + bl.y) : 1, tr.y + br.y > h ? h / (tr.y + br.y) : 1);
            if (s < 1) for (const c of [tl, tr, br, bl]) { c.x *= s; c.y *= s; }
            this.moveTo(x + tl.x, y);
            this.lineTo(x + w - tr.x, y);
            if (tr.x > 0) this.ellipse(x + w - tr.x, y + tr.y, tr.x, tr.y, 0, -Math.PI / 2, 0, false);
            this.lineTo(x + w, y + h - br.y);
            if (br.x > 0) this.ellipse(x + w - br.x, y + h - br.y, br.x, br.y, 0, 0, Math.PI / 2, false);
            this.lineTo(x + bl.x, y + h);
            if (bl.x > 0) this.ellipse(x + bl.x, y + h - bl.y, bl.x, bl.y, 0, Math.PI / 2, Math.PI, false);
            this.lineTo(x, y + tl.y);
            if (tl.x > 0) this.ellipse(x + tl.x, y + tl.y, tl.x, tl.y, 0, Math.PI, 1.5 * Math.PI, false);
            this.closePath();
        }

        // Text
        fillText(text, x, y) { ops.op_canvas_fill_text(this.#id, text, x, y); }
        strokeText(text, x, y) { ops.op_canvas_stroke_text(this.#id, text, x, y); }
        measureText(text) {
            // Full 13-field TextMetrics shaped in Rust (T1.2 font stack).
            // actualBoundingBox* come from the real glyph run, not a
            // derived ratio — this is what fingerprint sites probe.
            const m = ops.op_canvas_measure_text_full(this.#id, text);
            // Per-family micro-delta so canvas-based font detection works.
            // See `_fontFamilyWidthDelta` for rationale.
            const fam = _primaryFontFamily(this._font);
            const deltaPerChar = _fontFamilyWidthDelta(fam);
            const len = (typeof text === "string") ? text.length : 0;
            const widthDelta = deltaPerChar * Math.max(1, len) * 0.25;
            return {
                width: m.width + widthDelta,
                actualBoundingBoxLeft: m.actual_bounding_box_left,
                actualBoundingBoxRight: m.actual_bounding_box_right + widthDelta,
                actualBoundingBoxAscent: m.actual_bounding_box_ascent,
                actualBoundingBoxDescent: m.actual_bounding_box_descent,
                fontBoundingBoxAscent: m.font_bounding_box_ascent,
                fontBoundingBoxDescent: m.font_bounding_box_descent,
                emHeightAscent: m.em_height_ascent,
                emHeightDescent: m.em_height_descent,
                alphabeticBaseline: m.alphabetic_baseline,
                hangingBaseline: m.hanging_baseline,
                ideographicBaseline: m.ideographic_baseline,
            };
        }

        // Transform
        save() { const id = this.#id; this.#stack.push([this.#m.slice(), this.#dash.slice(), this.#dashOffset, this.#fill, this.#stroke, this.#lw, this.#alpha, this._font]); ops.op_canvas_save(id); }
        restore() { const id = this.#id; if (this.#stack.length) [this.#m, this.#dash, this.#dashOffset, this.#fill, this.#stroke, this.#lw, this.#alpha, this._font] = this.#stack.pop(); ops.op_canvas_restore(id); }
        translate(x, y) { const id = this.#id; x = +x; y = +y; if (Number.isFinite(x) && Number.isFinite(y)) { this.#m[4] += this.#m[0] * x + this.#m[2] * y; this.#m[5] += this.#m[1] * x + this.#m[3] * y; ops.op_canvas_translate(id, x, y); } }
        rotate(angle) {
            const id = this.#id; angle = +angle;
            if (Number.isFinite(angle)) {
                const c = Math.cos(angle), s = Math.sin(angle), [a, b, k, d] = this.#m;
                this.#m[0] = a * c + k * s; this.#m[1] = b * c + d * s; this.#m[2] = k * c - a * s; this.#m[3] = d * c - b * s;
                ops.op_canvas_rotate(id, angle);
            }
        }
        scale(x, y) { const id = this.#id; x = +x; y = +y; if (Number.isFinite(x) && Number.isFinite(y)) { this.#m[0] *= x; this.#m[1] *= x; this.#m[2] *= y; this.#m[3] *= y; ops.op_canvas_scale(id, x, y); } }
        transform(a, b, c, d, e, f) {
            const id = this.#id, n = [+a, +b, +c, +d, +e, +f];
            if (!n.every(Number.isFinite)) return;
            const [m0, m1, m2, m3, m4, m5] = this.#m;
            this.#m = [m0 * n[0] + m2 * n[1], m1 * n[0] + m3 * n[1], m0 * n[2] + m2 * n[3], m1 * n[2] + m3 * n[3], m0 * n[4] + m2 * n[5] + m4, m1 * n[4] + m3 * n[5] + m5];
            ops.op_canvas_set_transform(id, ...this.#m);
        }
        setTransform(a, b, c, d, e, f) {
            // Spec also accepts a single DOMMatrix-init dict; handle both shapes.
            const id = this.#id;
            if (arguments.length === 0) return this.resetTransform();
            const m = (typeof a === "object" && a !== null)
                ? [+(a.a ?? a.m11 ?? 1), +(a.b ?? a.m12 ?? 0), +(a.c ?? a.m21 ?? 0), +(a.d ?? a.m22 ?? 1), +(a.e ?? a.m41 ?? 0), +(a.f ?? a.m42 ?? 0)]
                : [+a, +b, +c, +d, +e, +f];
            if (m.every(Number.isFinite)) { this.#m = m; ops.op_canvas_set_transform(id, ...m); }
        }
        resetTransform() { const id = this.#id; this.#m = [1, 0, 0, 1, 0, 0]; ops.op_canvas_reset_transform(id); }
        getTransform() { void this.#id; return typeof globalThis.DOMMatrix === "function" ? new globalThis.DOMMatrix(this.#m) : { a: this.#m[0], b: this.#m[1], c: this.#m[2], d: this.#m[3], e: this.#m[4], f: this.#m[5] }; }
        reset() {
            const id = this.#id, c = _ctxCanvas.get(this);
            while (this.#stack.length) { this.#stack.pop(); ops.op_canvas_restore(id); }
            this.#resetState();
            const w = (c && (c.getAttribute ? parseInt(c.getAttribute("width")) : c.width)) || 300;
            const h = (c && (c.getAttribute ? parseInt(c.getAttribute("height")) : c.height)) || 150;
            ops.op_canvas_reset_transform(id); ops.op_canvas_begin_path(id);
            ops.op_canvas_set_fill_style(id, "#000000"); ops.op_canvas_set_stroke_style(id, "#000000");
            ops.op_canvas_set_line_width(id, 1); ops.op_canvas_set_global_alpha(id, 1); ops.op_canvas_set_font(id, "10px sans-serif");
            ops.op_canvas_clear_rect(id, 0, 0, w, h);
        }

        // Image data — real pixel ops
        getImageData(x, y, w, h) {
            const raw = ops.op_canvas_get_image_data(this.#id, x, y, w, h);
            return new ImageData(new Uint8ClampedArray(raw), w, h);
        }
        putImageData(imageData, dx, dy) {
            ops.op_canvas_put_image_data(this.#id, imageData.data, dx, dy, imageData.width, imageData.height);
        }
        createImageData(w, h) { return new ImageData(w, h); }
        drawImage(source, dx, dy) {
            // source can be another canvas element — get its internal ID
            if (source && source._canvasId !== undefined) {
                ops.op_canvas_draw_image(this.#id, source._canvasId, dx || 0, dy || 0);
            }
        }

        // Gradient — JS-side objects that track color stops
        createLinearGradient(x0, y0, x1, y1) {
            const stops = [];
            return {
                addColorStop(offset, color) { stops.push({ offset, color }); },
                _stops: stops, _type: 'linear', _x0: x0, _y0: y0, _x1: x1, _y1: y1,
            };
        }
        createRadialGradient(x0, y0, r0, x1, y1, r1) {
            const stops = [];
            return {
                addColorStop(offset, color) { stops.push({ offset, color }); },
                _stops: stops, _type: 'radial', _x0: x0, _y0: y0, _r0: r0, _x1: x1, _y1: y1, _r1: r1,
            };
        }
        createPattern(image, repetition) { return { _image: image, _repetition: repetition || 'repeat' }; }

        // Clip
        clip() { void this.#id; }
        isPointInPath() { void this.#id; return false; }
        isPointInStroke() { void this.#id; return false; }
    }

    // WebGL — routes through Canvas2D backend for real pixel output.
    // Some scripts call readPixels() after clearColor()+clear() and expect real data.
    class WebGLRenderingContext {
        constructor(canvasId, width, height, canvas = null) {
            this._canvasId = canvasId;
            this._width = width || 300;
            this._height = height || 150;
            this._clearColor = [0, 0, 0, 0];
            _ctxCanvas.set(this, canvas);
            this.drawingBufferWidth = this._width;
            this.drawingBufferHeight = this._height;
            // Copy constants to instance
            for (const k of Object.getOwnPropertyNames(WebGLRenderingContext)) {
                if (typeof WebGLRenderingContext[k] === 'number') this[k] = WebGLRenderingContext[k];
            }
        }

        // --- Real operations via Canvas2D backend ---
        clearColor(r, g, b, a) {
            this._clearColor = [Math.round(r*255), Math.round(g*255), Math.round(b*255), a];
        }
        clear(mask) {
            if (mask & 0x4000 && this._canvasId !== undefined) { // COLOR_BUFFER_BIT
                const [r, g, b, a] = this._clearColor;
                const color = `rgba(${r},${g},${b},${a})`;
                ops.op_canvas_set_fill_style(this._canvasId, color);
                ops.op_canvas_fill_rect(this._canvasId, 0, 0, this._width, this._height);
            }
        }
        readPixels(x, y, w, h, format, type, pixels) {
            if (this._canvasId === undefined || !pixels) return;
            // Canvas2D stores pixels top-down, WebGL is bottom-up — flip Y
            const flippedY = this._height - y - h;
            const data = ops.op_canvas_get_image_data(this._canvasId, x, Math.max(0, flippedY), w, h);
            for (let i = 0; i < data.length && i < pixels.length; i++) {
                pixels[i] = data[i];
            }
        }
        viewport(x, y, w, h) {
            this._width = w || this._width;
            this._height = h || this._height;
        }

        // --- Parameter queries (fingerprint-relevant values) ---
        //
        // All values come from the active StealthProfile's gpu_profile entry.
        // Loaded lazily the first time getParameter is called and cached on
        // the WebGLRenderingContext constructor itself (shared across
        // instances). Implementation note: this is now a STATIC accessor
        // wrapper around a closure-scoped cache loader so the methods
        // below don't reference `this._g` — that meant
        // `getParameter.call(somethingElse)` threw
        // `TypeError: this._g is not a function`, which some scripts
        // detect. Real Chrome's native methods don't have that dependency.
        static _g() {
            if (WebGLRenderingContext._gpuCache) return WebGLRenderingContext._gpuCache;
            // Defaults — used when no stealth profile is active. Must match
            // stealth::gpu::common_params_desktop() so probes that check for
            // non-zero MAX_TEXTURE_SIZE etc. don't see `null` in headless mode.
            // Defaults match captured Chrome 147 on macOS arm64
            // (tests/fixtures/chrome147/captured_macos_arm64.json).
            let vendor = "WebKit";
            let renderer = "WebKit WebGL";
            let version = "WebGL 2.0 (OpenGL ES 3.0 Chromium)";
            let shadingLang = "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)";
            let unmaskedVendor = "Google Inc. (Apple)";
            let unmaskedRenderer = "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)";
            let extensions = [];
            let params = {
                0x0D33: 16384,         // MAX_TEXTURE_SIZE
                0x851C: 16384,         // MAX_CUBE_MAP_TEXTURE_SIZE
                0x84E8: 16384,         // MAX_RENDERBUFFER_SIZE
                0x8073: 2048,          // MAX_3D_TEXTURE_SIZE
                0x8869: 16,            // MAX_VERTEX_ATTRIBS
                0x8DFB: 1024,          // MAX_VERTEX_UNIFORM_VECTORS
                0x8DFD: 15,            // MAX_VARYING_VECTORS
                0x8DFC: 1024,          // MAX_FRAGMENT_UNIFORM_VECTORS
                0x8872: 16,            // MAX_TEXTURE_IMAGE_UNITS
                0x8B4D: 16,            // MAX_VERTEX_TEXTURE_IMAGE_UNITS
                0x8B4C: 32,            // MAX_COMBINED_TEXTURE_IMAGE_UNITS
                // ALIASED_POINT_SIZE_RANGE — captured Chrome 147 macOS: [1, 511] typical
                0x846D: [1.0, 511.0],
                0x846E: [1.0, 1.0],    // ALIASED_LINE_WIDTH_RANGE — Chrome ANGLE on every OS = [1,1]
                0x0D3A: [16384, 16384],// MAX_VIEWPORT_DIMS — captured Chrome 147 macOS
                0x0D56: 8,             // DEPTH_BITS
                0x0D57: 8,             // STENCIL_BITS
                0x80AA: 2,             // SAMPLE_BUFFERS
                0x80A9: 4,             // SAMPLES
            };
            let shaderPrec = {};
            try {
                if (ops.op_has_stealth_profile()) {
                    const s = (k) => ops.op_get_profile_value(k);
                    unmaskedVendor = s("webgl_unmasked_vendor") || unmaskedVendor;
                    unmaskedRenderer = s("webgl_unmasked_renderer") || unmaskedRenderer;
                    version = s("webgl_version") || version;
                    shadingLang = s("webgl_shading_language_version") || shadingLang;
                    const extsJson = s("webgl_extensions");
                    if (extsJson) try { extensions = JSON.parse(extsJson); } catch {}
                    const paramsJson = s("webgl_params");
                    if (paramsJson) try {
                        // Array of [glenum, value] pairs → keyed object
                        for (const [k, v] of JSON.parse(paramsJson)) params[k] = v;
                    } catch {}
                    const spJson = s("webgl_shader_precision");
                    if (spJson) try {
                        // Array of [shader_type, precision_type, [min, max, precision]]
                        for (const [st, pt, v] of JSON.parse(spJson)) {
                            shaderPrec[`${st}:${pt}`] = { rangeMin: v[0], rangeMax: v[1], precision: v[2] };
                        }
                    } catch {}
                }
            } catch {}
            // Firefox WebGL coherence: Gecko reports "Mozilla" for VENDOR /
            // RENDERER and the UNMASKED_*_WEBGL strings, and a VERSION without
            // the "(OpenGL ES … Chromium)" suffix. Chrome's GL identity
            // ("WebKit" / "Google Inc." / "ANGLE (…)") under a Firefox UA is a
            // 100% tell, so override the whole GL identity for the FF profile.
            try {
                if (ops.op_has_stealth_profile() && /Firefox\//.test(ops.op_get_profile_value("user_agent") || "")) {
                    vendor = renderer = unmaskedVendor = unmaskedRenderer = "Mozilla";
                    version = "WebGL 2.0"; shadingLang = "WebGL GLSL ES 3.00";
                }
            } catch {}
            return (WebGLRenderingContext._gpuCache = {
                vendor, renderer, version, shadingLang, unmaskedVendor, unmaskedRenderer, extensions, params, shaderPrec,
            });
        }
        // FIX-D2: the WebGL **1.0** surface. `_g()` above is the WebGL **2.0**
        // surface; a `getContext("webgl")` context must NOT report the WebGL 2
        // version string or expose WebGL-2-only extensions (e.g.
        // `EXT_color_buffer_float`) — that cross-API mismatch differs from
        // real Chrome. Derived from the active
        // profile's `webgl1_*` values; falls back to `_g()` when the profile has
        // no distinct WebGL 1 surface (legacy profiles) → no behaviour change.
        static _g1() {
            if (WebGLRenderingContext._gpuCache1) return WebGLRenderingContext._gpuCache1;
            const base = WebGLRenderingContext._g();
            // Start from the base surface, then downgrade the version strings to
            // WebGL 1 whenever base describes a WebGL 2 surface (the apple_m3
            // default + the no-profile fallback). Legacy profiles whose shared
            // field already holds WebGL 1 data (e.g. nvidia) or masked Firefox
            // keep their base strings. Extensions: an empty list defers to
            // getSupportedExtensions()'s own WebGL-1 fallback.
            let version = base.version;
            let shadingLang = base.shadingLang;
            let extensions = base.extensions;
            const _ffWebGL = (function () {
                try { return ops.op_has_stealth_profile() && /Firefox\//.test(ops.op_get_profile_value("user_agent") || ""); }
                catch { return false; }
            })();
            if (/^WebGL 2/.test(version)) {
                // Firefox WebGL 1 reports "WebGL 1.0" with no "(OpenGL ES … Chromium)" suffix.
                version = _ffWebGL ? "WebGL 1.0" : "WebGL 1.0 (OpenGL ES 2.0 Chromium)";
                shadingLang = _ffWebGL ? "WebGL GLSL ES 1.0" : "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)";
            }
            try {
                if (ops.op_has_stealth_profile()) {
                    const v = ops.op_get_profile_value("webgl1_version");
                    const sl = ops.op_get_profile_value("webgl1_shading_language_version");
                    const extJson = ops.op_get_profile_value("webgl1_extensions");
                    if (v) version = v;
                    if (sl) shadingLang = sl;
                    if (extJson) {
                        try { const e = JSON.parse(extJson); if (e && e.length) extensions = e; } catch {}
                    }
                }
            } catch {}
            WebGLRenderingContext._gpuCache1 = { ...base, version, shadingLang, extensions };
            return WebGLRenderingContext._gpuCache1;
        }
        // Per-instance surface selector. `_isWebGL2 === false` only for a
        // context handed back by `getContext("webgl"/"experimental-webgl")`.
        // Anything else (incl. `getParameter.call(notACtx)`) → WebGL 2 surface,
        // preserving the pre-FIX-D2 default.
        static _surfaceFor(ctx) {
            return (ctx && ctx._isWebGL2 === false)
                ? WebGLRenderingContext._g1()
                : WebGLRenderingContext._g();
        }
        getParameter(pname) {
            const gpu = WebGLRenderingContext._surfaceFor(this);
            // String-valued parameters
            if (pname === 0x1F00) return gpu.vendor;                // VENDOR
            if (pname === 0x1F01) return gpu.renderer;              // RENDERER
            if (pname === 0x1F02) return gpu.version;               // VERSION
            if (pname === 0x8B8C) return gpu.shadingLang;           // SHADING_LANGUAGE_VERSION
            if (pname === 0x9245) return gpu.unmaskedVendor;        // UNMASKED_VENDOR_WEBGL
            if (pname === 0x9246) return gpu.unmaskedRenderer;      // UNMASKED_RENDERER_WEBGL
            // Runtime-dependent values (not from the catalog)
            if (pname === 0x0BA2) return [0, 0, this._width, this._height]; // VIEWPORT
            // Catalog-sourced numeric/array parameters
            if (gpu.params[pname] !== undefined) return gpu.params[pname];
            return null;
        }
        getSupportedExtensions() {
            const gpu = WebGLRenderingContext._surfaceFor(this);
            // Fallback if the catalog is empty (no profile active).
            // Captured from real Chrome 147 on macOS arm64. WebGL 1 contexts get
            // the WebGL-1 list (extensions promoted to core in WebGL 2 reappear;
            // WebGL-2-only ones absent); WebGL 2 contexts get the 36-ext list.
            if (!gpu.extensions.length) {
                if (this && this._isWebGL2 === false) {
                    return [
                        "ANGLE_instanced_arrays","EXT_blend_minmax","EXT_clip_control","EXT_color_buffer_half_float","EXT_depth_clamp",
                        "EXT_disjoint_timer_query","EXT_float_blend","EXT_frag_depth","EXT_polygon_offset_clamp","EXT_sRGB",
                        "EXT_shader_texture_lod","EXT_texture_compression_bptc","EXT_texture_compression_rgtc","EXT_texture_filter_anisotropic","EXT_texture_mirror_clamp_to_edge",
                        "KHR_parallel_shader_compile","OES_element_index_uint","OES_fbo_render_mipmap","OES_standard_derivatives","OES_texture_float",
                        "OES_texture_float_linear","OES_texture_half_float","OES_texture_half_float_linear","OES_vertex_array_object","WEBGL_blend_func_extended",
                        "WEBGL_color_buffer_float","WEBGL_compressed_texture_astc","WEBGL_compressed_texture_etc","WEBGL_compressed_texture_etc1","WEBGL_compressed_texture_pvrtc",
                        "WEBGL_compressed_texture_s3tc","WEBGL_compressed_texture_s3tc_srgb","WEBGL_debug_renderer_info","WEBGL_debug_shaders","WEBGL_depth_texture",
                        "WEBGL_draw_buffers","WEBGL_lose_context","WEBGL_multi_draw","WEBGL_polygon_mode",
                    ];
                }
                return [
                    "EXT_clip_control","EXT_color_buffer_float","EXT_color_buffer_half_float","EXT_conservative_depth","EXT_depth_clamp",
                    "EXT_disjoint_timer_query_webgl2","EXT_float_blend","EXT_polygon_offset_clamp","EXT_render_snorm","EXT_texture_compression_bptc",
                    "EXT_texture_compression_rgtc","EXT_texture_filter_anisotropic","EXT_texture_mirror_clamp_to_edge","EXT_texture_norm16","KHR_parallel_shader_compile",
                    "NV_shader_noperspective_interpolation","OES_draw_buffers_indexed","OES_sample_variables","OES_shader_multisample_interpolation","OES_texture_float_linear",
                    "WEBGL_blend_func_extended","WEBGL_clip_cull_distance","WEBGL_compressed_texture_astc","WEBGL_compressed_texture_etc","WEBGL_compressed_texture_etc1",
                    "WEBGL_compressed_texture_pvrtc","WEBGL_compressed_texture_s3tc","WEBGL_compressed_texture_s3tc_srgb","WEBGL_debug_renderer_info","WEBGL_debug_shaders",
                    "WEBGL_lose_context","WEBGL_multi_draw","WEBGL_polygon_mode","WEBGL_provoking_vertex","WEBGL_render_shared_exponent","WEBGL_stencil_texturing",
                ];
            }
            return gpu.extensions.slice();
        }
        getExtension(name) {
            if (name === "WEBGL_debug_renderer_info") return { UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246 };
            // Any supported extension gets a non-null stub. Fingerprinters
            // call getExtension(name) after getSupportedExtensions to verify.
            // Must agree with this context's getSupportedExtensions() surface —
            // a WebGL 1 ctx returning {} for a WebGL-2-only ext would contradict
            // its own extension list.
            const exts = this.getSupportedExtensions();
            if (exts && exts.includes(name)) return {};
            return null;
        }
        // getContextAttributes — returns the WebGLContextAttributes used at
        // creation. Real Chrome returns these specific defaults.
        getContextAttributes() {
            return {
                alpha: true, antialias: true, depth: true, failIfMajorPerformanceCaveat: false,
                powerPreference: "default", premultipliedAlpha: true, preserveDrawingBuffer: false,
                stencil: false, desynchronized: false, xrCompatible: false,
            };
        }
        isContextLost() { return false; }
        getShaderPrecisionFormat(shaderType, precisionType) {
            const gpu = WebGLRenderingContext._g();
            const key = `${shaderType}:${precisionType}`;
            if (gpu.shaderPrec[key]) return gpu.shaderPrec[key];
            // Fallback for unknown combinations — float-style values (our old behavior)
            return { rangeMin: 127, rangeMax: 127, precision: 23 };
        }

        // --- Shader/program stubs (needed for API surface) ---
        createShader() { return { _id: 1 }; }
        shaderSource() {}
        compileShader() {}
        getShaderInfoLog() { return ""; }
        getShaderParameter() { return true; }
        createProgram() { return { _id: 1 }; }
        attachShader() {}
        linkProgram() {}
        getProgramInfoLog() { return ""; }
        getProgramParameter() { return true; }
        useProgram() {}
        getUniformLocation() { return { _id: 0 }; }
        getAttribLocation() { return 0; }
        uniform1f() {}
        uniform1i() {}
        uniform2f() {}
        uniform3f() {}
        uniform4f() {}
        uniformMatrix4fv() {}
        createBuffer() { return { _id: 1 }; }
        bindBuffer() {}
        bufferData() {}
        enableVertexAttribArray() {}
        disableVertexAttribArray() {}
        vertexAttribPointer() {}
        drawArrays() {}
        drawElements() {}
        createTexture() { return { _id: 1 }; }
        bindTexture() {}
        texImage2D() {}
        texParameteri() {}
        activeTexture() {}
        generateMipmap() {}
        createFramebuffer() { return { _id: 1 }; }
        bindFramebuffer() {}
        framebufferTexture2D() {}
        createRenderbuffer() { return { _id: 1 }; }
        bindRenderbuffer() {}
        renderbufferStorage() {}
        framebufferRenderbuffer() {}
        checkFramebufferStatus() { return 0x8CD5; } // FRAMEBUFFER_COMPLETE
        enable() {}
        disable() {}
        blendFunc() {}
        blendEquation() {}
        depthFunc() {}
        depthMask() {}
        colorMask() {}
        scissor() {}
        pixelStorei() {}
        getError() { return 0; }
        flush() {}
        finish() {}
        deleteShader() {}
        deleteProgram() {}
        deleteBuffer() {}
        deleteTexture() {}
        deleteFramebuffer() {}
        deleteRenderbuffer() {}
    }
    Object.assign(WebGLRenderingContext, {
        // WebGL constants
        COLOR_BUFFER_BIT: 0x4000, DEPTH_BUFFER_BIT: 0x0100, STENCIL_BUFFER_BIT: 0x0400,
        TRIANGLES: 4, TRIANGLE_STRIP: 5, TRIANGLE_FAN: 6, LINES: 1, LINE_STRIP: 3, POINTS: 0,
        RGBA: 0x1908, UNSIGNED_BYTE: 0x1401, FLOAT: 0x1406, ARRAY_BUFFER: 0x8892, ELEMENT_ARRAY_BUFFER: 0x8893,
        FRAGMENT_SHADER: 0x8B30, VERTEX_SHADER: 0x8B31, COMPILE_STATUS: 0x8B81, LINK_STATUS: 0x8B82,
        // Parameter pname constants — scripts call e.g. gl.getParameter(gl.MAX_TEXTURE_SIZE).
        VENDOR: 0x1F00, RENDERER: 0x1F01, VERSION: 0x1F02, SHADING_LANGUAGE_VERSION: 0x8B8C,
        MAX_TEXTURE_SIZE: 0x0D33, MAX_CUBE_MAP_TEXTURE_SIZE: 0x851C, MAX_RENDERBUFFER_SIZE: 0x84E8,
        MAX_3D_TEXTURE_SIZE: 0x8073, MAX_VERTEX_ATTRIBS: 0x8869, MAX_VERTEX_UNIFORM_VECTORS: 0x8DFB,
        MAX_VARYING_VECTORS: 0x8DFD, MAX_FRAGMENT_UNIFORM_VECTORS: 0x8DFC, MAX_TEXTURE_IMAGE_UNITS: 0x8872,
        MAX_VERTEX_TEXTURE_IMAGE_UNITS: 0x8B4D, MAX_COMBINED_TEXTURE_IMAGE_UNITS: 0x8B4C,
        ALIASED_POINT_SIZE_RANGE: 0x846D, ALIASED_LINE_WIDTH_RANGE: 0x846E, MAX_VIEWPORT_DIMS: 0x0D3A,
        DEPTH_BITS: 0x0D56, STENCIL_BITS: 0x0D57, SAMPLE_BUFFERS: 0x80AA, SAMPLES: 0x80A9,
        // Shader-precision-format types
        LOW_FLOAT: 0x8DF0, MEDIUM_FLOAT: 0x8DF1, HIGH_FLOAT: 0x8DF2, LOW_INT: 0x8DF3, MEDIUM_INT: 0x8DF4, HIGH_INT: 0x8DF5,
    });

    // FIX-D2: WebGL2RenderingContext is a SEPARATE constructor from
    // WebGLRenderingContext (real Chrome: `WebGLRenderingContext !==
    // WebGL2RenderingContext`, and a webgl2 ctx has its own constructor +
    // "[object WebGL2RenderingContext]" tag). Pre-FIX-D2 we aliased the two,
    // so `WebGLRenderingContext === WebGL2RenderingContext` was a one-line bot
    // tell. The class shares all method bodies via inheritance; instances
    // carry `_isWebGL2 = true` (set in getContext) so the surface selector
    // returns the WebGL 2 surface. Static `_g/_g1/_surfaceFor/_gpuCache*` are
    // inherited and resolve to the same shared caches.
    class WebGL2RenderingContext extends WebGLRenderingContext {}

    // Web Audio API (15 interfaces + webkitAudioContext / webkitOfflineAudioContext)
    // is implemented natively in `webidl::audio` (Wave 3A, [Exposed=Window] only).

    // HTMLCanvasElement lives on the native DOM prototype chain
    // (EventTarget ← Node ← Element ← HTMLElement ← HTMLCanvasElement from
    // dom_bootstrap.js), so `document.createElement("canvas")` returns a
    // genuine native DOM Node that works with `appendChild` and receives
    // `getContext` / `toDataURL` / `toBlob` / `transferControlToOffscreen`
    // directly on `HTMLCanvasElement.prototype` below.
    globalThis.CanvasRenderingContext2D = CanvasRenderingContext2D;
    globalThis.WebGLRenderingContext = WebGLRenderingContext;
    // Symbol.toStringTag — some scripts check
    // Object.prototype.toString.call(ctx) which must return
    // "[object CanvasRenderingContext2D]" / "[object WebGLRenderingContext]"
    // (not "[object Object]"). Without this tag we show as a bot.
    try {
        for (const [_C, _tag] of [
            [CanvasRenderingContext2D, "CanvasRenderingContext2D"],
            [WebGLRenderingContext, "WebGLRenderingContext"],
            // FIX-D2: WebGL2RenderingContext is its own class now — give it its own
            // toStringTag so `Object.prototype.toString.call(gl2)` returns
            // "[object WebGL2RenderingContext]" (own prop shadows the inherited one).
            [WebGL2RenderingContext, "WebGL2RenderingContext"],
        ]) {
            Object.defineProperty(_C.prototype, Symbol.toStringTag, { value: _tag, configurable: true });
            Object.defineProperty(_C.prototype, 'constructor', { value: _C, configurable: true, writable: true });
            Object.defineProperty(_C.prototype, 'canvas', {
                get() { if (!(this instanceof _C) || !_ctxCanvas.has(this)) throw new TypeError("Illegal invocation"); return _ctxCanvas.get(this); },
                enumerable: true, configurable: true,
            });
            if (typeof _maskAsNative === 'function') _maskAsNative(_C.prototype, 'canvas');
        }
        for (const _n of Object.getOwnPropertyNames(CanvasRenderingContext2D.prototype)) {
            if (_n === 'constructor') continue;
            const _d = Object.getOwnPropertyDescriptor(CanvasRenderingContext2D.prototype, _n);
            if (_d && _d.configurable && !_d.enumerable) Object.defineProperty(CanvasRenderingContext2D.prototype, _n, { ..._d, enumerable: true });
        }
    } catch {}
    globalThis.WebGL2RenderingContext = WebGL2RenderingContext;

    // Install canvas-specific methods on `HTMLCanvasElement.prototype`
    // directly (NOT on Element.prototype). Real Chrome's DOM uses
    // WebIDL-generated bindings where `getContext` / `toDataURL` /
    // `toBlob` are own properties of HTMLCanvasElement.prototype with
    // brand-checking that throws `TypeError: Illegal invocation` when
    // called on a non-canvas `this`. Fingerprint probes check for
    // this via `Object.getOwnPropertyDescriptor(HTMLCanvasElement
    // .prototype, 'getContext')` and by calling methods with bogus
    // `this` to observe the error message.
    const _HTMLCanvasProto = globalThis.HTMLCanvasElement &&
        globalThis.HTMLCanvasElement.prototype;
    if (_HTMLCanvasProto) {
        // Brand-check helper: Chrome throws `TypeError: Illegal
        // invocation` with no stack-relevant info beyond the message.
        //
        // We accept either `tagName === "CANVAS"` (for HTML-parsed
        // canvases whose tag name is authoritative) or
        // `this instanceof HTMLCanvasElement` (for standalone
        // canvases from createElement whose constructor sets
        // tagName after assigning width/height). This matches the
        // shape probes fingerprinters actually run while allowing
        // partially-constructed canvases to pass the setter path.
        function _requireCanvas(self, methodName) {
            const ok =
                self &&
                (self.tagName === "CANVAS" ||
                    self instanceof globalThis.HTMLCanvasElement);
            if (!ok) {
                throw new TypeError(
                    "Failed to execute '" +
                        methodName +
                        "' on 'HTMLCanvasElement': Illegal invocation"
                );
            }
        }
        Object.defineProperty(_HTMLCanvasProto, "getContext", {
            value: function getContext(type) {
                _requireCanvas(this, "getContext");
                _ensureCanvasId(this);
                if (type === "2d") {
                    if (!this._ctx2d) this._ctx2d = new CanvasRenderingContext2D(this._canvasId, this);
                    return this._ctx2d;
                }
                if (type === "webgl" || type === "webgl2" || type === "experimental-webgl") {
                    const w = parseInt(this.getAttribute("width")) || 300;
                    const h = parseInt(this.getAttribute("height")) || 150;
                    // FIX-D2: distinct class + surface per requested version.
                    const isV2 = (type === "webgl2");
                    const k = isV2 ? "_glctx2" : "_glctx1";
                    let gl = this[k];
                    if (!gl) {
                        gl = isV2
                            ? new WebGL2RenderingContext(this._canvasId, w, h, this)
                            : new WebGLRenderingContext(this._canvasId, w, h, this);
                        gl._isWebGL2 = isV2;
                        this[k] = gl;
                    }
                    gl._canvasId = this._canvasId;
                    gl._width = gl.drawingBufferWidth = w;
                    gl._height = gl.drawingBufferHeight = h;
                    return gl;
                }
                return null;
            },
            writable: true,
            configurable: true,
            enumerable: false,
        });

        Object.defineProperty(_HTMLCanvasProto, "toDataURL", {
            value: function toDataURL(_type) {
                _requireCanvas(this, "toDataURL");
                // Auto-allocate a canvas if none yet — real Chrome
                // serializes any HTMLCanvasElement, even one whose 2D
                // context was never requested. The result is a fully
                // transparent PNG of the element's width × height.
                if (!this._canvasId) {
                    try { this.getContext("2d"); } catch (_e) {}
                }
                if (!this._canvasId) return "data:,";
                return ops.op_canvas_to_data_url(this._canvasId);
            },
            writable: true,
            configurable: true,
            enumerable: false,
        });

        Object.defineProperty(_HTMLCanvasProto, "toBlob", {
            value: function toBlob(cb, type) {
                _requireCanvas(this, "toBlob");
                if (typeof cb !== "function") {
                    throw new TypeError(
                        "Failed to execute 'toBlob' on 'HTMLCanvasElement': callback is not a function"
                    );
                }
                // Match Chrome: the callback fires asynchronously on
                // the next microtask, not synchronously.
                const url = this._canvasId ? ops.op_canvas_to_data_url(this._canvasId) : "data:,";
                queueMicrotask(() => {
                    try {
                        cb(new Blob([url], { type: type || "image/png" }));
                    } catch (_e) {}
                });
            },
            writable: true,
            configurable: true,
            enumerable: false,
        });

        // Note: `width` and `height` are deliberately NOT installed on
        // the prototype here. The standalone canvas class in this
        // bootstrap sets them as own instance properties in its
        // constructor before `tagName` is defined, so adding a
        // brand-checking prototype setter breaks construction. A
        // prototype-level width/height accessor would also collide
        // with HTML-parsed `<canvas>` elements whose `getAttribute`
        // path is already canonical. Leave them as instance props.
    }

    // OffscreenCanvas — real canvas-backed implementation.
    //
    // Replaces the minimal stub from window_bootstrap.js (which had
    // `getContext() → null`). With canvas_ext already wired in for
    // the main thread and an identical bootstrap loading in workers,
    // `new OffscreenCanvas(w, h).getContext('2d')` now returns a
    // functional CanvasRenderingContext2D backed by the same ops the
    // on-DOM `<canvas>` element uses — real fillRect, real text,
    // real toDataURL.
    //
    // Anti-fingerprint sites probe this path via
    // `const ctx = new OffscreenCanvas(w, h).getContext('2d'); ctx.fillText(...)`.
    class RealOffscreenCanvas extends EventTarget {
        constructor(width, height) {
            super();
            this.width = width | 0;
            this.height = height | 0;
            this._canvasId = 0;
            this._context = null;
        }
        getContext(type, _opts) {
            if (type === "2d") {
                if (!this._canvasId) {
                    this._canvasId = ops.op_canvas_create(this.width, this.height, _getOsName(), _getCanvasSeed());
                }
                if (!this._context) {
                    this._context = new CanvasRenderingContext2D(this._canvasId, this);
                }
                return this._context;
            }
            if (type === "webgl" || type === "webgl2" || type === "experimental-webgl") {
                // FP parity: a real OffscreenCanvas exposes WebGL. Some
                // fingerprint workers read webGLVendor/webGLRenderer via
                // `new OffscreenCanvas(1,1).getContext('webgl')` →
                // gl.getParameter(UNMASKED_VENDOR_WEBGL); returning null here
                // differed from real Chrome (the on-DOM <canvas> already
                // supports WebGL).
                // Back it with the same profile-spoofed context that <canvas>
                // getContext uses (canvas_bootstrap.js:1232-1234).
                if (!this._canvasId) {
                    this._canvasId = ops.op_canvas_create(this.width, this.height, _getOsName(), _getCanvasSeed());
                }
                const _k = (type === "webgl2") ? "_glctx2" : "_glctx1";
                if (!this[_k]) {
                    const isV2 = (type === "webgl2");
                    const gl = isV2
                        ? new WebGL2RenderingContext(this._canvasId, this.width, this.height, this)
                        : new WebGLRenderingContext(this._canvasId, this.width, this.height, this);
                    gl._isWebGL2 = isV2;
                    this[_k] = gl;
                }
                return this[_k];
            }
            return null;
        }
        transferToImageBitmap() {
            const self = this;
            return {
                width: self.width,
                height: self.height,
                _canvasId: self._canvasId,
                close() {},
            };
        }
        async convertToBlob(options) {
            const type = (options && options.type) || "image/png";
            if (!this._canvasId) {
                return new Blob([], { type });
            }
            // toDataURL returns `data:<type>;base64,<data>` — strip
            // the prefix and decode to bytes for a real Blob body.
            const url = ops.op_canvas_to_data_url(this._canvasId);
            const comma = url.indexOf(",");
            if (comma < 0) return new Blob([], { type });
            const b64 = url.slice(comma + 1);
            const bin = typeof atob === "function" ? atob(b64) : "";
            const bytes = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
            return new Blob([bytes], { type });
        }
    }
    Object.defineProperty(RealOffscreenCanvas.prototype, Symbol.toStringTag, {
        value: "OffscreenCanvas",
        configurable: true,
    });
    // Install as the canonical global — overwrites the window_bootstrap stub.
    globalThis.OffscreenCanvas = RealOffscreenCanvas;

    // Mask methods as native
    if (typeof _maskAsNative === 'function') {
        // Mask every own-function method/accessor on Canvas2D, OffscreenCanvas,
        // and WebGL[2]RenderingContext.prototype.
        // Many scripts inspect Function.prototype.toString of
        // these methods, which must serialize as native code. Iterating
        // the prototype's own names is durable as the engine grows method
        // coverage — every new method gets masked automatically.
        const _maskAllProtoFns = (proto) => {
            if (!proto) return;
            const names = [];
            for (const n of Object.getOwnPropertyNames(proto)) {
                if (n === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(proto, n);
                if (d && (typeof d.value === 'function' || typeof d.get === 'function' || typeof d.set === 'function')) names.push(n);
            }
            if (names.length) _maskAsNative(proto, ...names);
        };
        _maskAllProtoFns(CanvasRenderingContext2D.prototype);
        _maskAllProtoFns(RealOffscreenCanvas.prototype);

        // HTMLCanvasElement.prototype.transferControlToOffscreen — Chrome
        // 69+ method that returns a new OffscreenCanvas bound to this
        // element. Commonly probed as a real-Chrome
        // signal. Spec: https://html.spec.whatwg.org/#dom-canvas-transfercontroltooffscreen
        if (_HTMLCanvasProto && typeof _HTMLCanvasProto.transferControlToOffscreen !== "function") {
            const _transferControlToOffscreen = function transferControlToOffscreen() {
                const ok = this && (this.tagName === "CANVAS" ||
                    this instanceof globalThis.HTMLCanvasElement);
                if (!ok) {
                    throw new TypeError(
                        "Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': Illegal invocation");
                }
                if (this._offscreenTransferred) {
                    throw new DOMException(
                        "Cannot transfer control from a canvas for more than one time.",
                        "InvalidStateError");
                }
                const w = this.width || 300;
                const h = this.height || 150;
                this._offscreenTransferred = true;
                return new RealOffscreenCanvas(w, h);
            };
            Object.defineProperty(_HTMLCanvasProto, "transferControlToOffscreen", {
                value: _transferControlToOffscreen, configurable: true, writable: true,
            });
            try { _maskAsNative(_HTMLCanvasProto, 'transferControlToOffscreen'); } catch (_) {}
        }

        if (_HTMLCanvasProto) {
            _maskAsNative(_HTMLCanvasProto, 'getContext', 'toDataURL', 'toBlob');
        }
        if (globalThis.WebGLRenderingContext) _maskAllProtoFns(globalThis.WebGLRenderingContext.prototype);
        if (globalThis.WebGL2RenderingContext) _maskAllProtoFns(globalThis.WebGL2RenderingContext.prototype);
    }
})(globalThis);
