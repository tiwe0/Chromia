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

    // DOMException is installed natively by `webidl::dom_exception` ahead of bootstrap.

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

    // Crypto, SubtleCrypto, CryptoKey, and `crypto` singleton are installed
    // natively by `webidl::crypto` (Wave 4, [Exposed=(Window,Worker)]).

    // TextEncoder, TextDecoder, URLSearchParams, URL, Blob, File, FileReader,
    // FormData, AbortController, and AbortSignal are installed natively by
    // `webidl::install_wave1` ahead of this bootstrap (both page & worker).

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
    // Shared Web APIs Part 3 (ImageBitmap / DOMPoint / DOMMatrix).
    // ================================================================
    if (!globalThis.ImageBitmap) {
        globalThis.ImageBitmap = class ImageBitmap { constructor() { this.width = 0; this.height = 0; } close() {} };
        _maskAsNative(globalThis.ImageBitmap);
    }
    if (!globalThis.createImageBitmap) {
        globalThis.createImageBitmap = function() { return Promise.resolve(new globalThis.ImageBitmap()); };
        _maskAsNative(globalThis.createImageBitmap);
    }
    // DOMPoint*, DOMRect*, DOMMatrix*, DOMQuad, and WebKitCSSMatrix are
    // implemented natively in `webidl::geometry` (Wave 2).

})(globalThis);
