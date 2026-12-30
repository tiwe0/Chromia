//! Native WebIDL Wave 4 parity, Window/Worker/SecureContext exposure,
//! child-realm identity, Streams + Compression + WebCrypto functional & GC
//! tests, and the Full Chrome 148 WebIDL Surface Differential Scorecard
//! (Waves 1–4: all 119 native interfaces + 4 aliases = 123 native globals).

mod chrome_diff;
mod scorecard;
mod streams_crypto_tests;

use chromia::Page;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE4_INTERFACES_JS: &str = r#"[
    'ReadableStream', 'ReadableStreamDefaultReader', 'ReadableStreamBYOBReader',
    'ReadableStreamDefaultController', 'ReadableByteStreamController',
    'ReadableStreamBYOBRequest',
    'WritableStream', 'WritableStreamDefaultWriter', 'WritableStreamDefaultController',
    'TransformStream', 'TransformStreamDefaultController',
    'ByteLengthQueuingStrategy', 'CountQueuingStrategy',
    'CompressionStream', 'DecompressionStream',
    'Crypto', 'SubtleCrypto', 'CryptoKey'
]"#;

pub(crate) async fn eval_json_at_url(url: &str, script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_json(script_body: &str) -> Value {
    eval_json_at_url("https://example.com/app", script_body).await
}

pub(crate) async fn eval_async_json_at_url(url: &str, async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='root'>ok</div></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__probeOut = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__probeOut = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page
        .evaluate("globalThis.__probeOut || 'null'")
        .expect("read probe result");
    let envelope: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(
        envelope["ok"],
        Value::Bool(true),
        "async probe threw: {envelope}"
    );
    envelope["value"].clone()
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    eval_async_json_at_url("https://example.com/app", async_body).await
}

// ============================================================================
// Offline Wave 4 Native Surface Audit (all 18 [Exposed=(Window,Worker)] ifaces)
// ============================================================================

#[tokio::test]
async fn wave4_all_18_constructors_and_methods_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE4_INTERFACES_JS};
        const problems = [];
        for (const n of names) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc:' + JSON.stringify(gDesc));
            }}
            const ctorStr = Function.prototype.toString.call(C);
            if (ctorStr !== `function ${{n}}() {{ [native code] }}`) {{
                problems.push(n + ':ctor-toString:' + ctorStr);
            }}
            const p = C.prototype;
            if (!p) {{ problems.push(n + ':missing-prototype'); continue; }}
            const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
            if (!tagDesc || tagDesc.value !== n || tagDesc.writable !== false
                || tagDesc.enumerable !== false || tagDesc.configurable !== true) {{
                problems.push(n + ':bad-toStringTag:' + JSON.stringify(tagDesc));
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    const ms = Function.prototype.toString.call(d.value);
                    if (ms !== `function ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:method-toString:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (gs !== `function get ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:get-toString:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (ss !== `function set ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:set-toString:${{ss}}`);
                    }}
                }}
            }}
        }}
        // ReadableStream.prototype[Symbol.asyncIterator] === ReadableStream.prototype.values
        if (ReadableStream.prototype[Symbol.asyncIterator] !== ReadableStream.prototype.values) {{
            problems.push('ReadableStream:asyncIterator-not-values');
        }}
        // Native `window.crypto` getter descriptor & singleton identity
        const cDesc = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
        if (!cDesc || typeof cDesc.get !== 'function' || cDesc.set !== undefined
            || cDesc.enumerable !== true || cDesc.configurable !== true) {{
            problems.push('window.crypto:bad-desc:' + JSON.stringify(cDesc));
        }} else {{
            const gs = Function.prototype.toString.call(cDesc.get);
            if (gs !== 'function get crypto() {{ [native code] }}') {{
                problems.push('window.crypto:getter-toString:' + gs);
            }}
        }}
        if (!(crypto instanceof Crypto) || crypto !== crypto) {{
            problems.push('window.crypto:bad-instance');
        }}
        if (!(crypto.subtle instanceof SubtleCrypto) || crypto.subtle !== crypto.subtle) {{
            problems.push('crypto.subtle:bad-instance');
        }}
        // Zero transient Wave 4 hook leaks on globalThis
        for (const leak of ['__bo_crypto_set_secure', '__bo_bind_dom_hooks', '__bo_bind_dom_hooks_deferred']) {{
            if (leak in globalThis) problems.push('leaked-hook:' + leak);
        }}
        return {{ count: names.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 18);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave4_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE4_INTERFACES_JS};
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                class K extends fn {{}}
                leaks.push(label + ':unexpected-extends-ok');
            }} catch (e) {{
                const msg = String(e && e.message || e);
                if (msg.includes('=>') || msg.includes('return ') || msg.includes('op_')) {{
                    leaks.push(label + ':source-leak:' + msg.slice(0, 80));
                }}
            }}
        }};
        for (const n of names) {{
            const p = globalThis[n].prototype;
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') checkNonCtor(n + '.' + k, d.value);
                if (typeof d.get === 'function') checkNonCtor(n + '.get:' + k, d.get);
                if (typeof d.set === 'function') checkNonCtor(n + '.set:' + k, d.set);
            }}
        }}
        class MyRS extends ReadableStream {{}}
        class MyWS extends WritableStream {{}}
        class MyTS extends TransformStream {{}}
        class MyBL extends ByteLengthQueuingStrategy {{}}
        class MyCQ extends CountQueuingStrategy {{}}
        class MyCS extends CompressionStream {{}}
        class MyDS extends DecompressionStream {{}}
        return {{
            leaks,
            subRS: new MyRS() instanceof ReadableStream,
            subWS: new MyWS() instanceof WritableStream,
            subTS: new MyTS() instanceof TransformStream,
            subBL: new MyBL({{ highWaterMark: 16 }}).highWaterMark === 16,
            subCQ: new MyCQ({{ highWaterMark: 4 }}).highWaterMark === 4,
            subCS: new MyCS('gzip') instanceof CompressionStream,
            subDS: new MyDS('gzip') instanceof DecompressionStream,
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    assert_eq!(res["subRS"], true);
    assert_eq!(res["subWS"], true);
    assert_eq!(res["subTS"], true);
    assert_eq!(res["subBL"], true);
    assert_eq!(res["subCQ"], true);
    assert_eq!(res["subCS"], true);
    assert_eq!(res["subDS"], true);
}

#[tokio::test]
async fn wave4_prototype_chains_illegal_ctors_and_brand_checks() {
    let script = format!(
        r#"
        const names = {WAVE4_INTERFACES_JS};
        const chainsOk = names.every((n) => {{
            const C = globalThis[n];
            return Object.getPrototypeOf(C.prototype) === Object.prototype
                && Object.getPrototypeOf(C) === Function.prototype;
        }});
        const illegalCtors = [
            'ReadableStreamDefaultController', 'ReadableByteStreamController',
            'ReadableStreamBYOBRequest', 'WritableStreamDefaultController',
            'TransformStreamDefaultController', 'Crypto', 'SubtleCrypto', 'CryptoKey',
        ];
        const illegalOk = {{}};
        for (const n of illegalCtors) {{
            try {{ new globalThis[n](); illegalOk[n] = false; }}
            catch (e) {{ illegalOk[n] = e instanceof TypeError; }}
        }}
        const oneArgCtors = [
            'ReadableStreamDefaultReader', 'ReadableStreamBYOBReader',
            'WritableStreamDefaultWriter', 'ByteLengthQueuingStrategy',
            'CountQueuingStrategy', 'CompressionStream', 'DecompressionStream',
        ];
        const arityOk = {{}};
        for (const n of oneArgCtors) {{
            const C = globalThis[n];
            let threw = false;
            try {{ new C(); }} catch (e) {{ threw = e instanceof TypeError; }}
            arityOk[n] = C.length === 1 && threw;
        }}
        const brandChecks = {{}};
        const checkBrand = (label, fn) => {{
            try {{ fn(); brandChecks[label] = false; }}
            catch (e) {{ brandChecks[label] = e instanceof TypeError; }}
        }};
        checkBrand('RS.locked', () => Object.getOwnPropertyDescriptor(ReadableStream.prototype, 'locked').get.call({{}}));
        checkBrand('RS.getReader', () => ReadableStream.prototype.getReader.call({{}}));
        checkBrand('RSDR.releaseLock', () => ReadableStreamDefaultReader.prototype.releaseLock.call({{}}));
        checkBrand('RSBR.releaseLock', () => ReadableStreamBYOBReader.prototype.releaseLock.call({{}}));
        checkBrand('RSDC.close', () => ReadableStreamDefaultController.prototype.close.call({{}}));
        checkBrand('RBSC.close', () => ReadableByteStreamController.prototype.close.call({{}}));
        checkBrand('BYOBReq.respond', () => ReadableStreamBYOBRequest.prototype.respond.call({{}}, 0));
        checkBrand('WS.locked', () => Object.getOwnPropertyDescriptor(WritableStream.prototype, 'locked').get.call({{}}));
        checkBrand('WS.getWriter', () => WritableStream.prototype.getWriter.call({{}}));
        checkBrand('WSDW.releaseLock', () => WritableStreamDefaultWriter.prototype.releaseLock.call({{}}));
        checkBrand('WSDC.error', () => WritableStreamDefaultController.prototype.error.call({{}}));
        checkBrand('TS.readable', () => Object.getOwnPropertyDescriptor(TransformStream.prototype, 'readable').get.call({{}}));
        checkBrand('TSDC.terminate', () => TransformStreamDefaultController.prototype.terminate.call({{}}));
        checkBrand('BLQS.highWaterMark', () => Object.getOwnPropertyDescriptor(ByteLengthQueuingStrategy.prototype, 'highWaterMark').get.call({{}}));
        checkBrand('CQS.highWaterMark', () => Object.getOwnPropertyDescriptor(CountQueuingStrategy.prototype, 'highWaterMark').get.call({{}}));
        checkBrand('CS.readable', () => Object.getOwnPropertyDescriptor(CompressionStream.prototype, 'readable').get.call({{}}));
        checkBrand('DS.readable', () => Object.getOwnPropertyDescriptor(DecompressionStream.prototype, 'readable').get.call({{}}));
        checkBrand('Crypto.getRandomValues', () => Crypto.prototype.getRandomValues.call({{}}, new Uint8Array(4)));
        checkBrand('Crypto.randomUUID', () => Crypto.prototype.randomUUID.call({{}}));
        checkBrand('Crypto.subtle', () => Object.getOwnPropertyDescriptor(Crypto.prototype, 'subtle').get.call({{}}));
        checkBrand('CryptoKey.type', () => Object.getOwnPropertyDescriptor(CryptoKey.prototype, 'type').get.call({{}}));
        return {{ chainsOk, illegalOk, arityOk, brandChecks }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["chainsOk"], true, "res: {res:#}");
    for (k, v) in res["illegalOk"].as_object().unwrap() {
        assert_eq!(
            v,
            &Value::Bool(true),
            "illegal ctor failed for {k}: {res:#}"
        );
    }
    for (k, v) in res["arityOk"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "arity check failed for {k}: {res:#}");
    }
    for (k, v) in res["brandChecks"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "brand check failed for {k}: {res:#}");
    }
}

#[tokio::test]
async fn wave4_child_realms_expose_all_18_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave4(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_18: &[&str] = &[
        "ReadableStream",
        "ReadableStreamDefaultReader",
        "ReadableStreamBYOBReader",
        "ReadableStreamDefaultController",
        "ReadableByteStreamController",
        "ReadableStreamBYOBRequest",
        "WritableStream",
        "WritableStreamDefaultWriter",
        "WritableStreamDefaultController",
        "TransformStream",
        "TransformStreamDefaultController",
        "ByteLengthQueuingStrategy",
        "CountQueuingStrategy",
        "CompressionStream",
        "DecompressionStream",
        "Crypto",
        "SubtleCrypto",
        "CryptoKey",
    ];
    for &name in ALL_18 {
        let k = v8::String::new(scope, name).unwrap();
        let p_ctor = parent_global.get(scope, k.into()).unwrap();
        let c_ctor = child_global.get(scope, k.into()).unwrap();
        assert!(c_ctor.is_function(), "child realm missing {name}");
        assert_ne!(p_ctor, c_ctor, "child realm {name} must be realm-distinct");
    }

    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    let probe = v8::String::new(
        cs,
        r#"(() => {
            const rs = new ReadableStream({ start(c) { c.enqueue('ok'); c.close(); } });
            const ws = new WritableStream();
            const ts = new TransformStream();
            const cs = new CompressionStream('gzip');
            const ds = new DecompressionStream('gzip');
            const buf = crypto.getRandomValues(new Uint8Array(8));
            const uuid = crypto.randomUUID();
            return (rs instanceof ReadableStream)
                && (ws instanceof WritableStream)
                && (ts instanceof TransformStream)
                && (cs instanceof CompressionStream)
                && (ds instanceof DecompressionStream)
                && (crypto instanceof Crypto)
                && (crypto.subtle instanceof SubtleCrypto)
                && buf.length === 8
                && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(uuid);
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 4 Streams/Crypto operations failed"
    );
}

#[tokio::test]
async fn wave4_worker_exposes_all_18_interfaces_and_native_crypto() {
    let res = eval_async_json(
        r#"
        const workerSrc = `
            (async () => {
                const names = [
                    'ReadableStream', 'ReadableStreamDefaultReader', 'ReadableStreamBYOBReader',
                    'ReadableStreamDefaultController', 'ReadableByteStreamController',
                    'ReadableStreamBYOBRequest',
                    'WritableStream', 'WritableStreamDefaultWriter', 'WritableStreamDefaultController',
                    'TransformStream', 'TransformStreamDefaultController',
                    'ByteLengthQueuingStrategy', 'CountQueuingStrategy',
                    'CompressionStream', 'DecompressionStream',
                    'Crypto', 'SubtleCrypto', 'CryptoKey',
                ];
                const missing = names.filter(n => typeof self[n] !== 'function');
                const nonNative = names.filter(n =>
                    typeof self[n] === 'function'
                    && Function.prototype.toString.call(self[n]) !== 'function ' + n + '() { [native code] }'
                );
                const rs = new ReadableStream({
                    start(c) { c.enqueue(new TextEncoder().encode('worker-stream')); c.close(); }
                });
                const rt = rs.pipeThrough(new CompressionStream('gzip'))
                             .pipeThrough(new DecompressionStream('gzip'));
                const reader = rt.getReader();
                const parts = [];
                while (true) {
                    const { value, done } = await reader.read();
                    if (done) break;
                    parts.push(value);
                }
                const merged = new Uint8Array(parts.reduce((a, b) => a + b.byteLength, 0));
                let off = 0;
                for (const p of parts) { merged.set(p, off); off += p.byteLength; }
                const streamText = new TextDecoder().decode(merged);

                const dig = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')));
                const shaHex = Array.from(dig).map(b => b.toString(16).padStart(2, '0')).join('');
                const uuid = crypto.randomUUID();

                postMessage(JSON.stringify({
                    missing,
                    nonNative,
                    cryptoOk: self.crypto instanceof Crypto && self.crypto.subtle instanceof SubtleCrypto,
                    streamText,
                    shaHex,
                    uuidOk: /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(uuid),
                    noHookLeak: !('__bo_crypto_set_secure' in self),
                }));
            })().catch(e => postMessage(JSON.stringify({ err: String(e && e.stack || e) })));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
        return await new Promise((resolve, reject) => {
            const w = new Worker(url);
            w.onmessage = (e) => {
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            };
            w.onerror = (e) => reject(e);
        });
        "#,
    )
    .await;
    assert_eq!(res["err"], Value::Null, "worker threw: {res:#}");
    assert_eq!(res["missing"], serde_json::json!([]), "worker: {res:#}");
    assert_eq!(res["nonNative"], serde_json::json!([]), "worker: {res:#}");
    assert_eq!(res["cryptoOk"], true, "worker: {res:#}");
    assert_eq!(res["streamText"], "worker-stream", "worker: {res:#}");
    assert_eq!(
        res["shaHex"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "worker: {res:#}"
    );
    assert_eq!(res["uuidOk"], true, "worker: {res:#}");
    assert_eq!(res["noHookLeak"], true, "worker: {res:#}");
}

#[tokio::test]
async fn wave4_insecure_context_hides_subtle_crypto_and_crypto_key_without_proxy() {
    let res = eval_json_at_url(
        "http://example.com/insecure",
        r#"
        const protoNames = Object.getOwnPropertyNames(Crypto.prototype).sort();
        const arr = crypto.getRandomValues(new Uint8Array(16));
        const desc = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
        return {
            isSecure: globalThis.isSecureContext,
            cryptoIsInstance: crypto instanceof Crypto,
            subtleCtorAbsent: typeof globalThis.SubtleCrypto === 'undefined' && !('SubtleCrypto' in globalThis),
            cryptoKeyAbsent: typeof globalThis.CryptoKey === 'undefined' && !('CryptoKey' in globalThis),
            protoNames,
            subtleProp: crypto.subtle === undefined,
            randomUuidProp: crypto.randomUUID === undefined,
            streamsStillPresent: typeof ReadableStream === 'function'
                && typeof WritableStream === 'function'
                && typeof TransformStream === 'function'
                && typeof CompressionStream === 'function'
                && typeof DecompressionStream === 'function',
            randomLen: arr.length,
            cryptoGetterNative: typeof desc?.get === 'function'
                && Function.prototype.toString.call(desc.get) === 'function get crypto() { [native code] }',
            noHookLeak: !('__bo_crypto_set_secure' in globalThis),
        };
        "#,
    )
    .await;
    assert_eq!(res["isSecure"], false, "res: {res:#}");
    assert_eq!(res["cryptoIsInstance"], true, "res: {res:#}");
    assert_eq!(res["subtleCtorAbsent"], true, "res: {res:#}");
    assert_eq!(res["cryptoKeyAbsent"], true, "res: {res:#}");
    assert_eq!(
        res["protoNames"],
        serde_json::json!(["constructor", "getRandomValues"]),
        "insecure Crypto.prototype must match Chrome 148: {res:#}"
    );
    assert_eq!(res["subtleProp"], true, "res: {res:#}");
    assert_eq!(res["randomUuidProp"], true, "res: {res:#}");
    assert_eq!(res["streamsStillPresent"], true, "res: {res:#}");
    assert_eq!(res["randomLen"], 16, "res: {res:#}");
    assert_eq!(res["cryptoGetterNative"], true, "res: {res:#}");
    assert_eq!(res["noHookLeak"], true, "res: {res:#}");
}

// Keep `BrowserJsRuntime` imported in module root for sibling modules.
pub(crate) fn new_clean_runtime(html: &str) -> BrowserJsRuntime {
    let dom = chromia::html_parser::parse_html(html);
    BrowserJsRuntime::new(dom)
}
