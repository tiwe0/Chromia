((globalThis) => {
    const ops = Deno.core.ops;
    const _createResponseSym = Symbol.for("__browser_oxide_create_response__");
    // Capture the native internal Response factory installed ahead of bootstrap
    // (non-snapshot / worker mode) and immediately delete the transient symbol
    // from globalThis so zero browser_oxide symbols leak onto `window`.
    let _createResponse = typeof globalThis[_createResponseSym] === "function"
        ? globalThis[_createResponseSym]
        : null;
    try { delete globalThis[_createResponseSym]; } catch (_) {}

    const _BASE62 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    function _webkitFormBoundary() {
        let out = "----WebKitFormBoundary";
        for (let i = 0; i < 16; i++) {
            out += _BASE62[Math.floor(Math.random() * _BASE62.length)];
        }
        return out;
    }

    // Pull the net::cookies jar snapshot for the current origin into
    // globalThis.__jsCookies so that document.cookie is always in sync.
    // Called after every fetch response and by page.rs after navigation.
    async function _syncCookiesFromNet(url) {
        try {
            url = url || globalThis.location?.href;
            if (!url || url === "about:blank") return;
            const cookieStr = await ops.op_cookie_get(url);
            if (!globalThis.__jsCookies) globalThis.__jsCookies = Object.create(null);
            if (!cookieStr) return;
            for (const pair of cookieStr.split(";")) {
                const eq = pair.indexOf("=");
                if (eq < 0) continue;
                const k = pair.slice(0, eq).trim();
                const v = pair.slice(eq + 1).trim();
                if (k) globalThis.__jsCookies[k] = v;
            }
        } catch (e) { /* ignore */ }
    }
    globalThis.__syncCookiesFromNet = _syncCookiesFromNet;

    // Normalize any native Headers/object/array init into a plain {lower-name: value} object
    function _flattenHeaders(h) {
        const out = {};
        if (!h) return out;
        const HeadersCtor = globalThis.Headers;
        if ((HeadersCtor && h instanceof HeadersCtor) || (typeof h.forEach === "function" && typeof h.get === "function")) {
            h.forEach((v, k) => { out[String(k).toLowerCase()] = String(v); });
        } else if (Array.isArray(h)) {
            for (const [k, v] of h) out[String(k).toLowerCase()] = String(v);
        } else if (typeof h === "object") {
            for (const [k, v] of Object.entries(h)) out[String(k).toLowerCase()] = String(v);
        }
        return out;
    }

    // Construct a genuine native Response via the privately captured internal
    // WebIDL factory (preserving exact url, type, redirected, rawBytes, and
    // status 0 for CSP-blocked responses), falling back to `new Response(...)`.
    function _makeResponse(opts) {
        if (typeof _createResponse === "function") {
            return _createResponse(opts);
        }
        const ResponseCtor = globalThis.Response;
        const body = opts.rawBytes != null ? opts.rawBytes : (opts.body ?? null);
        return new ResponseCtor(body, {
            status: opts.status || 200,
            statusText: opts.statusText ?? "",
            headers: opts.headers ?? {},
        });
    }

    function _bytesToBase64(u8) {
        let bin = "";
        for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
        return btoa(bin);
    }

    // Real fetch() using Rust op (Headers, Request, Response, and FormData are
    // installed natively by `webidl::install_wave1`).
    globalThis.fetch = async function fetch(input, init = {}) {
        const RequestCtor = globalThis.Request;
        let url, method, body, headers;
        let signal = init && init.signal != null ? init.signal : null;
        let effectiveInit = init || {};
        let inputRequest = null;

        if (typeof input === "string") {
            url = input;
        } else if (RequestCtor && input instanceof RequestCtor) {
            inputRequest = input;
            url = input.url;
            if (signal == null) signal = input.signal;
            effectiveInit = {
                method: input.method,
                headers: input.headers,
                ...effectiveInit,
            };
        } else {
            url = String(input);
        }

        // Honor pre-aborted AbortSignal immediately per Fetch spec.
        if (signal && signal.aborted) {
            if (signal.reason !== undefined) throw signal.reason;
            if (typeof globalThis.DOMException === "function") {
                throw new globalThis.DOMException("The operation was aborted.", "AbortError");
            }
            const err = new Error("The operation was aborted.");
            err.name = "AbortError";
            throw err;
        }

        // Resolve relative URLs against current location (like a real browser).
        // Note: URLs like "ftp:" (scheme with no authority) are treated by the
        // URL spec as a relative path component, so `new URL("ftp:", base)`
        // resolves to "<base_origin>/ftp:" — matching real Chrome exactly.
        if (typeof url === "string" && !url.startsWith("http://") && !url.startsWith("https://") && !url.startsWith("data:") && !url.startsWith("blob:")) {
            try {
                const base = globalThis.location?.href || "about:blank";
                if (base && base !== "about:blank") {
                    // Empty url resolves to the document URL itself (real Chrome:
                    // fetch('') hits location.href). Handle empty explicitly so
                    // challenge POSTs (fetch('') / sendBeacon('')) resolve cleanly.
                    url = (url === "") ? base : new URL(url, base).href;
                }
            } catch (e) { /* keep original URL if resolution fails */ }
        }

        // Reject URLs that still can't be fetched after resolution.
        if (
            url &&
            !url.startsWith("http://") &&
            !url.startsWith("https://") &&
            !url.startsWith("data:") &&
            !url.startsWith("blob:")
        ) {
            throw new TypeError("Failed to fetch");
        }

        // blob: URLs short-circuit the HTTP client: look up the bytes
        // in the Rust BlobRegistry and synthesise a native Response. Matches
        // Chrome's `fetch(URL.createObjectURL(blob))` shape — returns
        // 200 with the blob's bytes and content-type.
        if (url && url.startsWith("blob:")) {
            let resp;
            try {
                resp = ops.op_blob_fetch_bytes(url);
            } catch (e) {
                throw new TypeError("Failed to fetch: " + e.message);
            }
            if (!resp || !resp.found) {
                // Unknown blob URL — the spec says a network error.
                throw new TypeError("Failed to fetch: unknown blob URL");
            }
            // `resp.bytes` comes back from serde as an array of numbers;
            // coerce to Uint8Array so Response.arrayBuffer/blob/bytes hand
            // back exact bytes.
            const bytes = resp.bytes instanceof Uint8Array
                ? resp.bytes
                : new Uint8Array(resp.bytes);
            const contentType = resp.content_type || "application/octet-stream";
            return _makeResponse({
                rawBytes: bytes,
                status: 200,
                statusText: "OK",
                headers: { "content-type": contentType },
                url,
                type: "basic",
                redirected: false,
            });
        }

        method = (effectiveInit.method ?? "GET").toUpperCase();
        // Body can be: string, ArrayBuffer, TypedArray (Uint8Array), Blob,
        // FormData, URLSearchParams, Request body, or null. We must preserve
        // binary fidelity for `application/octet-stream` POSTs.
        //
        // Rust op_fetch accepts the body as a marker-prefixed string:
        //   "s:<text>"   — plain UTF-8 string body
        //   "b:<base64>" — base64-encoded binary body
        let rawBody = effectiveInit.body;
        if (rawBody === undefined && inputRequest && inputRequest.body !== null) {
            rawBody = await inputRequest.arrayBuffer();
        }

        // When the body is a FormData, the browser ALWAYS serializes it to
        // multipart/form-data with an auto-generated boundary and sets its
        // own Content-Type (a manually-set Content-Type is ignored for
        // FormData). Track the boundary so we can force the header below.
        let multipartBoundary = null;
        let urlencodedBody = false;
        let blobContentType = null;
        const _isFormData =
            typeof FormData !== "undefined" && rawBody instanceof FormData;
        const _isUSP =
            typeof URLSearchParams !== "undefined" && rawBody instanceof URLSearchParams;
        const _isBlob =
            typeof Blob !== "undefined" && rawBody instanceof Blob;
        if (rawBody == null) {
            body = "";
        } else if (typeof rawBody === "string") {
            body = "s:" + rawBody;
        } else if (rawBody instanceof ArrayBuffer || ArrayBuffer.isView(rawBody)) {
            // Convert typed array / ArrayBuffer → Uint8Array → base64.
            const u8 =
                rawBody instanceof Uint8Array
                    ? rawBody
                    : new Uint8Array(rawBody.buffer || rawBody, rawBody.byteOffset || 0, rawBody.byteLength);
            body = "b:" + _bytesToBase64(u8);
        } else if (_isFormData) {
            // Serialize FormData → multipart with a Chrome-authentic WebKit boundary.
            // Some challenge scripts POST their proof as FormData; without
            // this we sent the literal "[object FormData]" and the server
            // rejected the POST with 400 "Invalid boundary for
            // multipart/form-data request".
            multipartBoundary = _webkitFormBoundary();
            const enc = new TextEncoder();
            const chunks = [];
            for (const [name, value] of rawBody.entries()) {
                chunks.push(enc.encode("--" + multipartBoundary + "\r\n"));
                if (typeof Blob !== "undefined" && value instanceof Blob) {
                    const fn = value.name || "blob";
                    const ct = value.type || "application/octet-stream";
                    chunks.push(enc.encode(
                        'Content-Disposition: form-data; name="' + name +
                        '"; filename="' + fn + '"\r\n' +
                        "Content-Type: " + ct + "\r\n\r\n"
                    ));
                    const ab = await value.arrayBuffer();
                    chunks.push(new Uint8Array(ab));
                    chunks.push(enc.encode("\r\n"));
                } else {
                    chunks.push(enc.encode(
                        'Content-Disposition: form-data; name="' + name + '"\r\n\r\n' +
                        String(value) + "\r\n"
                    ));
                }
            }
            chunks.push(enc.encode("--" + multipartBoundary + "--\r\n"));
            let totalLen = 0;
            for (const c of chunks) totalLen += c.byteLength;
            const merged = new Uint8Array(totalLen);
            let offset = 0;
            for (const c of chunks) {
                merged.set(c, offset);
                offset += c.byteLength;
            }
            body = "b:" + _bytesToBase64(merged);
        } else if (_isUSP) {
            // URLSearchParams → application/x-www-form-urlencoded.
            body = "s:" + rawBody.toString();
            urlencodedBody = true;
        } else if (_isBlob) {
            const ab = await rawBody.arrayBuffer();
            body = "b:" + _bytesToBase64(new Uint8Array(ab));
            if (rawBody.type) blobContentType = rawBody.type;
        } else if (typeof ReadableStream !== "undefined" && rawBody instanceof ReadableStream) {
            const ab = await new globalThis.Response(rawBody).arrayBuffer();
            body = "b:" + _bytesToBase64(new Uint8Array(ab));
        } else {
            body = "s:" + String(rawBody);
        }
        headers = _flattenHeaders(effectiveInit.headers);

        // FIX-FORMDATA: a FormData body's Content-Type is browser-controlled —
        // FORCE our generated boundary, overriding any (boundaryless)
        // Content-Type the page set, exactly as Chrome does.
        if (multipartBoundary) {
            headers["content-type"] =
                "multipart/form-data; boundary=" + multipartBoundary;
        } else if (urlencodedBody && !headers["content-type"]) {
            headers["content-type"] = "application/x-www-form-urlencoded;charset=UTF-8";
        } else if (blobContentType && !headers["content-type"]) {
            headers["content-type"] = blobContentType;
        }

        // Auto-set Content-Type for POSTs with a body (mirrors Chrome fetch default)
        if (body && !headers["content-type"] && (method === "POST" || method === "PUT" || method === "PATCH")) {
            headers["content-type"] = "text/plain;charset=UTF-8";
        }

        // Pass the page's origin as a pseudo header so the net layer can
        // compute sec-fetch-site (same-origin vs cross-site) and set Origin /
        // Referer correctly. Chrome's fetch API always carries these.
        try {
            const loc = globalThis.location;
            if (loc && loc.origin && loc.origin !== "null") {
                headers["x-browser-oxide-origin"] = loc.origin;
            } else if (loc && loc.href && loc.href !== "about:blank") {
                const u = new URL(loc.href);
                headers["x-browser-oxide-origin"] = u.origin;
            }
        } catch {}

        try {
            const startTime = performance.now();
            const result = await ops.op_fetch(url, method, headers, body);

            const browser_oxide = globalThis._browser_oxide;
            const fetchLog = browser_oxide && browser_oxide.__fetchLog;
            if (fetchLog) {
                fetchLog.push({ method, url, status: result.status });
            }

            const entries = browser_oxide && browser_oxide.__perfResourceEntries;
            if (entries) {
                entries.push({ url, type: "fetch", startTime, duration: performance.now() - startTime, size: result.body ? result.body.length : 0 });
            }

            // Sync cookies from the net jar into document.cookie so subsequent JS
            // reads (including challenge polling loops) see Set-Cookie
            // values that arrived via this response.
            await _syncCookiesFromNet(url);
            const redirected = Boolean(result.url && url && result.url !== url);
            return _makeResponse({
                body: result.body,
                status: result.status,
                statusText: result.status_text,
                headers: result.headers,
                url: result.url,
                type: result.status === 0 ? "opaque" : "basic",
                redirected,
            });
        } catch (e) {
            // Log error for audit
            const browser_oxide = globalThis._browser_oxide;
            const fetchLog = browser_oxide && browser_oxide.__fetchLog;
            if (fetchLog) {
                fetchLog.push({ method, url, status: 0, error: e.message });
            }
            throw new TypeError("Failed to fetch: " + e.message);
        }
    };

    // Snapshot-build handoff: when running inside `snapshot.rs` (before
    // `webidl::install_wave1`), expose a one-shot binder on `fetch` that
    // `response_statics::bind_internal_response_factory` invokes and immediately
    // deletes upon snapshot restore — leaving zero symbols on `window` or `fetch`.
    if (!_createResponse) {
        Object.defineProperty(globalThis.fetch, _createResponseSym, {
            value: function (fn) { _createResponse = fn; },
            enumerable: false,
            configurable: true,
            writable: true,
        });
    }

    // CSP violation drain — pulls violations the Rust gates queued and
    // dispatches `securitypolicyviolation` events for each on document
    // and window. Real Chrome dispatches the event synchronously at
    // the moment of block; we batch + drain because our gates run
    // off-OpState. Drain on a few timed checkpoints so listeners
    // installed early in page lifecycle catch the events.
    function _drainCspViolations() {
        try {
            const violations = ops.op_drain_csp_violations();
            if (!violations || !violations.length) return;
            for (const v of violations) {
                let ev;
                try {
                    ev = new SecurityPolicyViolationEvent("securitypolicyviolation", {
                        bubbles: true,
                        cancelable: false,
                        blockedURI: v.blockedURI,
                        violatedDirective: v.violatedDirective,
                        effectiveDirective: v.effectiveDirective,
                        disposition: v.disposition,
                    });
                } catch (_) {
                    // Fallback if SecurityPolicyViolationEvent is unavailable.
                    ev = new CustomEvent("securitypolicyviolation", {
                        bubbles: true, cancelable: false, detail: v,
                    });
                }
                try { if (globalThis.document) globalThis.document.dispatchEvent(ev); } catch (_) {}
                try { globalThis.dispatchEvent(ev); } catch (_) {}
                if (globalThis.console && typeof console.error === 'function') {
                    console.error(
                        "Refused to load '" + v.blockedURI +
                        "' because it violates the following Content Security Policy directive: \"" +
                        v.effectiveDirective + "\"."
                    );
                }
            }
        } catch (_) { /* best-effort */ }
    }

    Promise.resolve().then(_drainCspViolations);
    if (typeof setTimeout === "function") {
        setTimeout(_drainCspViolations, 0);
        setTimeout(_drainCspViolations, 50);
        setTimeout(_drainCspViolations, 250);
    }
    Object.defineProperty(globalThis, "__drainCspViolations", {
        value: _drainCspViolations, enumerable: false, configurable: true,
    });

    // Mask Function.prototype.toString so scripts that inspect `fetch`
    // see `function fetch() { [native code] }` (as in real Chrome).
    // `Headers`, `Request`, and `Response` are genuine native V8 API
    // constructors installed by `webidl::install_wave1` and need no JS mask.
    if (typeof globalThis._maskFunction === 'function') {
        try { globalThis._maskFunction(globalThis.fetch, 'fetch'); } catch (_) {}
    }
})(globalThis);
