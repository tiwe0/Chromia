((globalThis) => {
    const ops = Deno.core.ops;
    const _nativeTag = Symbol.for('__browser_oxide_native__');
    
    // Helpers used by various bootstraps. Ensure they exist in Workers too.
    const _defNav = (name, get) => Object.defineProperty(globalThis.navigator, name, { get, enumerable: true, configurable: true });
    const _defProtoGetter = (proto, name, get) => Object.defineProperty(proto, name, { get, enumerable: true, configurable: true });
    const _defProtoMethod = (proto, name, value) => {
        Object.defineProperty(proto, name, { value, writable: true, enumerable: true, configurable: true });
        _maskAsNative(proto, name);
    };
    const _maskAsNative = globalThis._maskAsNative || ((...args) => {
        for (const item of args) {
            if (typeof item === 'function') {
                try {
                    Object.defineProperty(item, 'toString', {
                        value: function toString() { return `function ${item.name || ''}() { [native code] }`; },
                        configurable: true
                    });
                } catch (_) {}
            } else if (item && typeof item === 'object') {
                for (const key of Object.getOwnPropertyNames(item)) {
                    if (typeof item[key] === 'function') _maskAsNative(item[key]);
                }
            }
        }
    });
    const _p = (key, fallback) => {
        if (ops.op_has_stealth_profile && ops.op_has_stealth_profile()) {
            const v = ops.op_get_profile_value(key);
            return v !== "" ? v : fallback;
        }
        return fallback;
    };

    // ================================================================
    // DOMException — Chrome-shaped.
    // ================================================================
    if (!globalThis.DOMException) {
        globalThis.DOMException = class DOMException extends Error {
            constructor(message = "", name = "Error") {
                super(message);
                this.name = name;
                this.code = 0;
            }
        };
        Object.defineProperty(globalThis.DOMException.prototype, Symbol.toStringTag, { value: "DOMException", configurable: true });
        _maskAsNative(globalThis.DOMException);
    }

    // ================================================================
    // atob / btoa — Chrome-shaped.
    // ================================================================
    if (!globalThis.atob) {
        globalThis.atob = function atob(s) {
            if (arguments.length === 0) throw new TypeError("Failed to execute 'atob' on 'Window': 1 argument required, but only 0 present.");
            const input = String(s).replace(/[\t\n\f\r ]/g, "");
            if (input.length === 0) return "";
            const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let out = "";
            for (let i = 0; i < input.length; i += 4) {
                const a = chars.indexOf(input[i]), b = chars.indexOf(input[i+1]);
                const c = chars.indexOf(input[i+2]), d = chars.indexOf(input[i+3]);
                out += String.fromCharCode((a << 2) | (b >> 4));
                if (c !== -1 && c !== 64) out += String.fromCharCode(((b & 15) << 4) | (c >> 2));
                if (d !== -1 && d !== 64) out += String.fromCharCode(((c & 3) << 6) | d);
            }
            return out;
        };
        _maskAsNative(globalThis.atob);
    }
    if (!globalThis.btoa) {
        globalThis.btoa = function btoa(s) {
            if (arguments.length === 0) throw new TypeError("Failed to execute 'btoa' on 'Window': 1 argument required, but only 0 present.");
            const str = String(s);
            for (let i = 0; i < str.length; i++) {
                if (str.charCodeAt(i) > 255) throw new DOMException("Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError");
            }
            const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let out = "";
            for (let i = 0; i < str.length; i += 3) {
                const a = str.charCodeAt(i), b = str.charCodeAt(i+1), c = str.charCodeAt(i+2);
                out += chars[a >> 2] + chars[((a & 3) << 4) | (b >> 4)];
                out += (isNaN(b) ? "=" : chars[((b & 15) << 2) | (c >> 6)]);
                out += (isNaN(c) ? "=" : chars[c & 63]);
            }
            return out;
        };
        _maskAsNative(globalThis.btoa);
    }

    // ================================================================
    // Crypto / SubtleCrypto classes + prototype.
    // ================================================================
    class Crypto {}
    globalThis.Crypto = Crypto;
    const _CryptoProto = Crypto.prototype;

    class SubtleCrypto {}
    globalThis.SubtleCrypto = SubtleCrypto;
    const _SubtleProto = SubtleCrypto.prototype;
    const _subtleInstance = Object.create(_SubtleProto);

    const _toBytes = (src) => {
        if (src == null) return new Uint8Array(0);
        if (src instanceof Uint8Array) return src;
        if (src instanceof ArrayBuffer) return new Uint8Array(src);
        if (ArrayBuffer.isView(src)) return new Uint8Array(src.buffer, src.byteOffset, src.byteLength);
        return new Uint8Array(src);
    };

    _defProtoMethod(_SubtleProto, 'digest', function digest(algorithm, data) {
        try {
            const algName = typeof algorithm === 'string' ? algorithm : (algorithm && algorithm.name) || "";
            const bytes = _toBytes(data);
            const out = ops.op_crypto_digest(String(algName), bytes);
            return Promise.resolve(out.buffer.slice(out.byteOffset, out.byteOffset + out.byteLength));
        } catch (e) { return Promise.reject(e); }
    });
    const _subtleNotImplemented = (name) => function (...args) {
        return Promise.reject(new DOMException(`${name} not implemented`, "NotSupportedError"));
    };
    for (const m of ['sign','verify','encrypt','decrypt','generateKey','importKey','exportKey','deriveKey','deriveBits','wrapKey','unwrapKey']) {
        _defProtoMethod(_SubtleProto, m, _subtleNotImplemented(m));
    }

    _defProtoMethod(_CryptoProto, 'getRandomValues', function getRandomValues(arr) {
        if (!ArrayBuffer.isView(arr)) throw new TypeError("getRandomValues expects an ArrayBufferView");
        if (arr.byteLength > 65536) throw new DOMException("QuotaExceededError", "QuotaExceededError");
        const u8 = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
        ops.op_crypto_random_fill(u8);
        return arr;
    });
    _defProtoMethod(_CryptoProto, 'randomUUID', function randomUUID() {
        const b = new Uint8Array(16);
        ops.op_crypto_random_fill(b);
        b[6] = (b[6] & 0x0f) | 0x40; b[8] = (b[8] & 0x3f) | 0x80;
        const hex = [];
        for (let i = 0; i < 16; i++) hex.push(b[i].toString(16).padStart(2, '0'));
        return `${hex.slice(0,4).join('')}-${hex.slice(4,6).join('')}-${hex.slice(6,8).join('')}-${hex.slice(8,10).join('')}-${hex.slice(10,16).join('')}`;
    });
    _defProtoGetter(_CryptoProto, 'subtle', () => _subtleInstance);

    Object.defineProperty(_CryptoProto, Symbol.toStringTag, { value: "Crypto", configurable: true });
    Object.defineProperty(_SubtleProto, Symbol.toStringTag, { value: "SubtleCrypto", configurable: true });

    globalThis.crypto = Object.create(_CryptoProto);

    // ================================================================
    // TextEncoder / TextDecoder.
    // ================================================================
    if (!globalThis.TextEncoder || !TextEncoder.prototype.encodeInto) {
        class TextEncoder {
            constructor() {}
            encode(str) {
                str = String(str == null ? "" : str);
                const buf = [];
                for (let i = 0; i < str.length; i++) {
                    let c = str.charCodeAt(i);
                    if (c >= 0xD800 && c <= 0xDBFF && i + 1 < str.length) {
                        const low = str.charCodeAt(i + 1);
                        if (low >= 0xDC00 && low <= 0xDFFF) { c = 0x10000 + ((c - 0xD800) << 10) + (low - 0xDC00); i++; }
                    }
                    if (c < 0x80) buf.push(c);
                    else if (c < 0x800) buf.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
                    else if (c < 0x10000) buf.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
                    else buf.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 0x3f), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
                }
                return new Uint8Array(buf);
            }
            encodeInto(source, destination) {
                if (!(destination instanceof Uint8Array)) throw new TypeError("encodeInto destination must be a Uint8Array");
                source = String(source == null ? "" : source);
                let read = 0, written = 0;
                for (let i = 0; i < source.length; i++) {
                    let c = source.charCodeAt(i);
                    let extraChar = 0;
                    if (c >= 0xD800 && c <= 0xDBFF && i + 1 < source.length) {
                        const low = source.charCodeAt(i + 1);
                        if (low >= 0xDC00 && low <= 0xDFFF) { c = 0x10000 + ((c - 0xD800) << 10) + (low - 0xDC00); extraChar = 1; }
                    }
                    let bytes;
                    if (c < 0x80) bytes = [c];
                    else if (c < 0x800) bytes = [0xc0 | (c >> 6), 0x80 | (c & 0x3f)];
                    else if (c < 0x10000) bytes = [0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f)];
                    else bytes = [0xf0 | (c >> 18), 0x80 | ((c >> 12) & 0x3f), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f)];
                    if (written + bytes.length > destination.length) break;
                    for (let j = 0; j < bytes.length; j++) destination[written + j] = bytes[j];
                    written += bytes.length; read += 1 + extraChar; if (extraChar) i++;
                }
                return { read, written };
            }
        }
        globalThis.TextEncoder = TextEncoder;
        _defProtoGetter(TextEncoder.prototype, 'encoding', () => "utf-8");
        _defProtoMethod(TextEncoder.prototype, 'encode', TextEncoder.prototype.encode);
        _defProtoMethod(TextEncoder.prototype, 'encodeInto', TextEncoder.prototype.encodeInto);
        _maskAsNative(TextEncoder);
    }
    if (!globalThis.TextDecoder || !('encoding' in TextDecoder.prototype)) {
        class TextDecoder {
            constructor(label = "utf-8", options = {}) {
                this._label = String(label).toLowerCase(); this._fatal = !!options.fatal; this._ignoreBOM = !!options.ignoreBOM;
            }
            decode(buf, options) {
                if (buf === undefined) return "";
                let bytes = _toBytes(buf);
                let str = "", i = 0;
                if (!this._ignoreBOM && bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) i = 3;
                while (i < bytes.length) {
                    const b0 = bytes[i];
                    if (b0 < 0x80) { str += String.fromCharCode(b0); i++; }
                    else if ((b0 & 0xe0) === 0xc0 && i + 1 < bytes.length) { const cp = ((b0 & 0x1f) << 6) | (bytes[i+1] & 0x3f); str += String.fromCharCode(cp); i += 2; }
                    else if ((b0 & 0xf0) === 0xe0 && i + 2 < bytes.length) { const cp = ((b0 & 0x0f) << 12) | ((bytes[i+1] & 0x3f) << 6) | (bytes[i+2] & 0x3f); str += String.fromCharCode(cp); i += 3; }
                    else if ((b0 & 0xf8) === 0xf0 && i + 3 < bytes.length) {
                        let cp = ((b0 & 0x07) << 18) | ((bytes[i+1] & 0x3f) << 12) | ((bytes[i+2] & 0x3f) << 6) | (bytes[i+3] & 0x3f);
                        cp -= 0x10000; str += String.fromCharCode(0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3ff)); i += 4;
                    }
                    else { if (this._fatal) throw new TypeError("The encoded data was not valid."); str += "\uFFFD"; i++; }
                }
                return str;
            }
        }
        globalThis.TextDecoder = TextDecoder;
        _defProtoGetter(TextDecoder.prototype, 'encoding', function encoding() { return this._label || "utf-8"; });
        _defProtoGetter(TextDecoder.prototype, 'fatal', function fatal() { return this._fatal; });
        _defProtoGetter(TextDecoder.prototype, 'ignoreBOM', function ignoreBOM() { return this._ignoreBOM; });
        _defProtoMethod(TextDecoder.prototype, 'decode', TextDecoder.prototype.decode);
        _maskAsNative(TextDecoder);
    }

    // ================================================================
    // URL / URLSearchParams.
    // ================================================================
    // Always install our polyfills. V8 may expose half-initialized native
    // URLSearchParams/URL bindings that throw "Illegal constructor" —
    // forcing our pure-JS implementations guarantees constructability.
    {
        const _uspMap = new WeakMap();
        function URLSearchParams(init) {
            const p = [];
            if (typeof init === "string") {
                const s = init.startsWith("?") ? init.slice(1) : init;
                for (const pair of s.split("&")) { const eq = pair.indexOf("="); if (eq < 0) { if (pair) p.push([decodeURIComponent(pair), ""]); } else { p.push([decodeURIComponent(pair.slice(0, eq)), decodeURIComponent(pair.slice(eq + 1))]); } }
            } else if (init && typeof init === "object") { for (const [k, v] of Object.entries(init)) p.push([String(k), String(v)]); }
            _uspMap.set(this, p);
        }
        URLSearchParams.prototype.get = function(name) { const p = _uspMap.get(this); const e = p.find(([k]) => k === name); return e ? e[1] : null; };
        URLSearchParams.prototype.getAll = function(name) { return _uspMap.get(this).filter(([k]) => k === name).map(([, v]) => v); };
        URLSearchParams.prototype.has = function(name) { return _uspMap.get(this).some(([k]) => k === name); };
        URLSearchParams.prototype.set = function(name, value) { const p = _uspMap.get(this); let f = false; const np = p.filter(([k]) => { if (k === name && !f) { f = true; return true; } return k !== name; }); if (f) np.find(([k]) => k === name)[1] = String(value); else np.push([name, String(value)]); _uspMap.set(this, np); };
        URLSearchParams.prototype.append = function(name, value) { _uspMap.get(this).push([String(name), String(value)]); };
        URLSearchParams.prototype.delete = function(name) { _uspMap.set(this, _uspMap.get(this).filter(([k]) => k !== name)); };
        URLSearchParams.prototype.toString = function() { return _uspMap.get(this).map(([k, v]) => encodeURIComponent(k) + "=" + encodeURIComponent(v)).join("&"); };
        URLSearchParams.prototype.forEach = function(cb, t) { for (const [k, v] of _uspMap.get(this)) cb.call(t, v, k, this); };
        URLSearchParams.prototype.keys = function() { return _uspMap.get(this).map(([k]) => k)[Symbol.iterator](); };
        URLSearchParams.prototype.values = function() { return _uspMap.get(this).map(([, v]) => v)[Symbol.iterator](); };
        URLSearchParams.prototype.entries = function() { return _uspMap.get(this)[Symbol.iterator](); };
        URLSearchParams.prototype[Symbol.iterator] = function() { return this.entries(); };
        Object.defineProperty(URLSearchParams.prototype, 'size', { get: function() { return _uspMap.get(this).length; } });
        Object.defineProperty(URLSearchParams, 'name', { value: 'URLSearchParams', configurable: true });
        try {
            Object.defineProperty(globalThis, 'URLSearchParams', { value: URLSearchParams, writable: true, configurable: true, enumerable: false });
        } catch (_) { globalThis.URLSearchParams = URLSearchParams; }
        _maskAsNative(globalThis.URLSearchParams);
    }
    {
        globalThis.URL = class URL {
            constructor(url, base) {
                let full = String(url);
                // Opaque-scheme handling (WHATWG URL spec: blob, data,
                // javascript, about, mailto, tel, view-source). Must run
                // BEFORE base-URL joining so `new URL("data:...", base)`
                // preserves the opaque URI instead of joining it onto `base`.
                // Real Chrome returns the scheme + ":" as `.protocol` and
                // "null" for `.origin`; our http-style regex below would emit
                // "" for both. vNext/10.
                const _trimmed = full.trim();
                const _opaqueMatch = _trimmed.match(/^(blob|data|javascript|about|mailto|tel|view-source):/i);
                if (_opaqueMatch) {
                    const scheme = _opaqueMatch[1].toLowerCase();
                    this.protocol = scheme + ':';
                    this.pathname = _trimmed.slice(scheme.length + 1);
                    this.href = this.protocol + this.pathname;
                    this.search = '';
                    this.hash = '';
                    this.host = '';
                    this.hostname = '';
                    this.port = '';
                    this.origin = 'null';
                    this.username = '';
                    this.password = '';
                    this.searchParams = new URLSearchParams('');
                    return;
                }
                if (base && !full.match(/^[a-z]+:\/\//i)) {
                    const b = String(base);
                    if (full.startsWith('//')) { const proto = b.match(/^([a-z]+:)/i); full = (proto ? proto[1] : 'https:') + full; }
                    else if (full.startsWith('/')) { const m = b.match(/^([a-z]+:\/\/[^/]+)/i); full = m ? m[1] + full : full; }
                    else { full = b.replace(/[^/]*$/, '') + full; }
                }
                const m = full.match(/^([a-z]+):\/\/([^/:]+)(?::(\d+))?(\/[^?#]*)?(\?[^#]*)?(#.*)?$/i);
                if (m) {
                    this.protocol = m[1].toLowerCase() + ':'; this.hostname = m[2]; this.port = m[3] || '';
                    this.pathname = m[4] || '/'; this.search = m[5] || ''; this.hash = m[6] || '';
                    this.host = this.port ? this.hostname + ':' + this.port : this.hostname;
                    this.origin = this.protocol + '//' + this.host; this.href = this.origin + this.pathname + this.search + this.hash;
                } else {
                    this.href = full; this.protocol = ''; this.hostname = ''; this.port = '';
                    this.pathname = full; this.search = ''; this.hash = ''; this.host = ''; this.origin = 'null';
                }
                this.username = ''; this.password = ''; this.searchParams = new URLSearchParams(this.search);
            }
            toString() { return this.href; }
            toJSON() { return this.href; }
            static createObjectURL(obj) {
                const u = 'blob:' + (globalThis.location && globalThis.location.origin || 'null') + '/' + _randomUUID();
                let data, contentType = '';
                if (obj && obj._data instanceof Uint8Array) { data = obj._data; contentType = String(obj.type || ''); }
                else if (obj instanceof Uint8Array) data = obj;
                else if (typeof obj === 'string') data = new TextEncoder().encode(obj);
                else data = new Uint8Array();
                try { ops.op_blob_register(u, data, contentType); } catch (e) {}
                return u;
            }
            static revokeObjectURL(url) { try { ops.op_blob_revoke(url); } catch (e) {} }
        };
        _maskAsNative(globalThis.URL);
    }
    function _randomUUID() {
        if (globalThis.crypto && typeof globalThis.crypto.randomUUID === 'function') { try { return globalThis.crypto.randomUUID(); } catch (e) {} }
        return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, c => {
            const r = Math.random() * 16 | 0; return (c === 'x' ? r : (r & 0x3 | 0x8)).toString(16);
        });
    }

    // ================================================================
    // Blob / File.
    // ================================================================
    if (!globalThis.Blob) {
        const _encoder = new TextEncoder();
        const _decoder = new TextDecoder();
        globalThis.Blob = class Blob {
            constructor(parts = [], options = {}) {
                this.type = options.type || "";
                const arrays = parts.map(p => {
                    if (typeof p === "string") return _encoder.encode(p);
                    if (p instanceof ArrayBuffer) return new Uint8Array(p);
                    if (ArrayBuffer.isView(p)) return new Uint8Array(p.buffer, p.byteOffset, p.byteLength);
                    if (p instanceof Blob) return p._data;
                    return _encoder.encode(String(p));
                });
                const totalLen = arrays.reduce((s, a) => s + a.byteLength, 0);
                const merged = new Uint8Array(totalLen);
                let offset = 0;
                for (const a of arrays) { merged.set(a, offset); offset += a.byteLength; }
                this._data = merged; this.size = totalLen;
            }
            text() { return Promise.resolve(_decoder.decode(this._data)); }
            arrayBuffer() { return Promise.resolve(this._data.buffer.slice(this._data.byteOffset, this._data.byteOffset + this._data.byteLength)); }
            slice(start = 0, end = this.size, type = "") {
                const sliced = this._data.slice(start, end);
                const b = new Blob([], { type }); b._data = sliced; b.size = sliced.byteLength; return b;
            }
            // P2b — Blob.prototype.stream(). Was missing; SPA state persisters
            // (e.g. duolingo: `new Blob([...]).stream().pipeThrough(new
            // CompressionStream('gzip'))`) threw `.stream is not a function`,
            // aborting the event-loop drain before React's commit → empty #root.
            stream() {
                const data = this._data;
                if (typeof globalThis.ReadableStream === 'function') {
                    return new globalThis.ReadableStream({
                        start(controller) {
                            if (data && data.byteLength) controller.enqueue(data);
                            controller.close();
                        }
                    });
                }
                // Minimal fallback if ReadableStream is unavailable.
                let done = false;
                return { getReader() { return { read() { if (done) return Promise.resolve({ done: true, value: undefined }); done = true; return Promise.resolve({ done: false, value: data }); }, releaseLock() {}, cancel() { return Promise.resolve(); } }; } };
            }
        };
        _maskAsNative(globalThis.Blob);
    }
    if (!globalThis.File) {
        globalThis.File = class File extends Blob {
            constructor(parts, name, options = {}) { super(parts, options); this.name = name; this.lastModified = options.lastModified || Date.now(); }
        };
        _maskAsNative(globalThis.File);
    }

    // ================================================================
    // FormData.
    // ================================================================
    if (!globalThis.FormData) {
        globalThis.FormData = class FormData {
            #data;
            constructor() { this.#data = []; }
            append(name, value) { this.#data.push([String(name), value]); }
            delete(name) { this.#data = this.#data.filter(([k]) => k !== name); }
            get(name) { const p = this.#data.find(([k]) => k === name); return p ? p[1] : null; }
            getAll(name) { return this.#data.filter(([k]) => k === name).map(([, v]) => v); }
            has(name) { return this.#data.some(([k]) => k === name); }
            set(name, value) { this.delete(name); this.append(name, value); }
            forEach(cb, thisArg) { for (const [k, v] of this.#data) cb.call(thisArg, v, k, this); }
            keys() { return this.#data.map(([k]) => k)[Symbol.iterator](); }
            values() { return this.#data.map(([, v]) => v)[Symbol.iterator](); }
            entries() { return this.#data[Symbol.iterator](); }
            [Symbol.iterator]() { return this.entries(); }
        };
        _maskAsNative(globalThis.FormData);
    }

    // ================================================================
    // AbortController / AbortSignal.
    // ================================================================
    if (!globalThis.AbortController) {
        class AbortSignal {
            constructor() { this.aborted = false; this.reason = undefined; this._listeners = []; }
            addEventListener(type, cb) { if (type === "abort") this._listeners.push(cb); }
            removeEventListener(type, cb) { if (type === "abort") this._listeners = this._listeners.filter(l => l !== cb); }
            throwIfAborted() { if (this.aborted) throw this.reason; }
            static abort(reason) { const sig = new AbortSignal(); sig.aborted = true; sig.reason = reason || new DOMException("The operation was aborted.", "AbortError"); return sig; }
            static timeout(ms) {
                const sig = new AbortSignal();
                setTimeout(() => {
                    sig.aborted = true; sig.reason = new DOMException("The operation timed out.", "TimeoutError");
                    for (const cb of sig._listeners) cb();
                }, ms);
                return sig;
            }
        }
        class AbortController {
            constructor() { this.signal = new AbortSignal(); }
            abort(reason) {
                if (this.signal.aborted) return;
                this.signal.aborted = true;
                this.signal.reason = reason || new DOMException("The operation was aborted.", "AbortError");
                for (const cb of this.signal._listeners) cb();
            }
        }
        globalThis.AbortController = AbortController;
        globalThis.AbortSignal = AbortSignal;
        _maskAsNative(AbortController, AbortSignal);
    }

    // ================================================================
    // OffscreenCanvas.
    // ================================================================
    if (!globalThis.OffscreenCanvas) {
        class OffscreenCanvas {
            constructor(width, height) { this.width = width | 0; this.height = height | 0; }
            getContext(_type, _opts) { return null; }
            transferToImageBitmap() { return { width: this.width, height: this.height, close() {} }; }
            convertToBlob(options) { return Promise.resolve(new Blob([], { type: (options && options.type) || "image/png" })); }
        }
        Object.defineProperty(OffscreenCanvas.prototype, Symbol.toStringTag, { value: "OffscreenCanvas", configurable: true, });
        globalThis.OffscreenCanvas = OffscreenCanvas;
        _maskAsNative(OffscreenCanvas);
    }

    // IndexedDB is installed by js/indexeddb_bootstrap.js (single canonical module).

    // ================================================================
    // Shared Web APIs Part 3.
    // ================================================================
    if (!globalThis.FileReader) {
        // Real FileReader. Previously a no-op stub that returned empty
        // strings/buffers — some challenge scripts call readAsDataURL(blob)
        // to base64-encode a payload before POSTing it; an empty result
        // caused the script to bail with "challenge data URL was
        // malformed", and the server then served a small stub page.
        const _readerEncode = (bytes) => {
            // Manual base64 over Uint8Array via btoa(binary-string). btoa
            // is fine on UTF-8-clean ranges (0-255); we feed it raw bytes
            // mapped through String.fromCharCode.
            let bin = '';
            // Chunk to avoid blowing the call stack on large blobs.
            const CHUNK = 0x8000;
            for (let i = 0; i < bytes.length; i += CHUNK) {
                bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
            }
            return btoa(bin);
        };
        const _readerDispatch = (self, name) => {
            const ev = { target: self, type: name };
            if (self['on' + name]) setTimeout(() => self['on' + name](ev), 0);
        };
        globalThis.FileReader = class FileReader extends EventTarget {
            static EMPTY = 0; static LOADING = 1; static DONE = 2;
            constructor() {
                super();
                this.readyState = 0; this.result = null; this.error = null;
                this.onload = null; this.onloadstart = null; this.onloadend = null;
                this.onprogress = null; this.onerror = null; this.onabort = null;
            }
            readAsText(blob, encoding) {
                try {
                    const bytes = (blob && blob._data) ? blob._data : new Uint8Array(0);
                    const dec = new TextDecoder(encoding || 'utf-8');
                    this.result = dec.decode(bytes);
                } catch (e) { this.error = e; this.result = null; }
                this.readyState = 2;
                _readerDispatch(this, 'load'); _readerDispatch(this, 'loadend');
            }
            readAsDataURL(blob) {
                try {
                    const bytes = (blob && blob._data) ? blob._data : new Uint8Array(0);
                    const b64 = _readerEncode(bytes);
                    const mime = (blob && blob.type) || 'application/octet-stream';
                    this.result = `data:${mime};base64,${b64}`;
                } catch (e) { this.error = e; this.result = null; }
                this.readyState = 2;
                _readerDispatch(this, 'load'); _readerDispatch(this, 'loadend');
            }
            readAsArrayBuffer(blob) {
                try {
                    const bytes = (blob && blob._data) ? blob._data : new Uint8Array(0);
                    // Copy into a fresh ArrayBuffer matching the blob exactly
                    const buf = new ArrayBuffer(bytes.byteLength);
                    new Uint8Array(buf).set(bytes);
                    this.result = buf;
                } catch (e) { this.error = e; this.result = null; }
                this.readyState = 2;
                _readerDispatch(this, 'load'); _readerDispatch(this, 'loadend');
            }
            readAsBinaryString(blob) {
                try {
                    const bytes = (blob && blob._data) ? blob._data : new Uint8Array(0);
                    let bin = '';
                    const CHUNK = 0x8000;
                    for (let i = 0; i < bytes.length; i += CHUNK) {
                        bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
                    }
                    this.result = bin;
                } catch (e) { this.error = e; this.result = null; }
                this.readyState = 2;
                _readerDispatch(this, 'load'); _readerDispatch(this, 'loadend');
            }
            abort() { this.readyState = 2; _readerDispatch(this, 'abort'); _readerDispatch(this, 'loadend'); }
        };
        _maskAsNative(globalThis.FileReader);
    }
    if (!globalThis.ImageBitmap) {
        globalThis.ImageBitmap = class ImageBitmap { constructor() { this.width = 0; this.height = 0; } close() {} };
        _maskAsNative(globalThis.ImageBitmap);
    }
    if (!globalThis.createImageBitmap) {
        globalThis.createImageBitmap = function() { return Promise.resolve(new globalThis.ImageBitmap()); };
        _maskAsNative(globalThis.createImageBitmap);
    }
    if (!globalThis.DOMPoint) {
        globalThis.DOMPoint = class DOMPoint {
            constructor(x, y, z, w) { this.x = x || 0; this.y = y || 0; this.z = z || 0; this.w = w === undefined ? 1 : w; }
            matrixTransform() { return new DOMPoint(this.x, this.y, this.z, this.w); }
            toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
            static fromPoint(p) { return new DOMPoint(p?.x, p?.y, p?.z, p?.w); }
        };
        globalThis.DOMPointReadOnly = globalThis.DOMPoint;
        _maskAsNative(globalThis.DOMPoint);
    }
    if (!globalThis.DOMMatrix) {
        globalThis.DOMMatrix = class DOMMatrix {
            constructor(init) {
                this.a = 1; this.b = 0; this.c = 0; this.d = 1; this.e = 0; this.f = 0;
                this.m11 = 1; this.m12 = 0; this.m13 = 0; this.m14 = 0;
                this.m21 = 0; this.m22 = 1; this.m23 = 0; this.m24 = 0;
                this.m31 = 0; this.m32 = 0; this.m33 = 1; this.m34 = 0;
                this.m41 = 0; this.m42 = 0; this.m43 = 0; this.m44 = 1;
                this.is2D = true; this.isIdentity = true;
            }
            multiply() { return new DOMMatrix(); } translate() { return new DOMMatrix(); } scale() { return new DOMMatrix(); } rotate() { return new DOMMatrix(); } inverse() { return new DOMMatrix(); } transformPoint(p) { return new DOMPoint(p?.x, p?.y, p?.z, p?.w); } toString() { return "matrix(1, 0, 0, 1, 0, 0)"; } toFloat32Array() { return new Float32Array(16); } toFloat64Array() { return new Float64Array(16); } static fromMatrix(m) { return new DOMMatrix(); } static fromFloat32Array() { return new DOMMatrix(); } static fromFloat64Array() { return new DOMMatrix(); }
        };
        globalThis.DOMMatrixReadOnly = globalThis.DOMMatrix;
        globalThis.WebKitCSSMatrix = globalThis.DOMMatrix;
        _maskAsNative(globalThis.DOMMatrix);
    }

})(globalThis);
