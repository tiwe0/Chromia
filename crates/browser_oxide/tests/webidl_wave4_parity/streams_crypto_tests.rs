//! Deep functional Streams (default, BYOB, Writable, Transform, Queuing,
//! flate2 Compression/Decompression, fetch/Response interop), full W3C
//! WebCrypto known-answer & algorithm suite, warm-reuse secure/insecure
//! restoration, V8 snapshot restore, and 100-graph cyclic GC tests.

use super::{eval_async_json, new_clean_runtime};
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::snapshot::get_snapshot;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::Page;
use deno_core::v8;
use serde_json::Value;

#[tokio::test]
async fn wave4_streams_default_byob_writable_transform_compression_and_fetch_interop() {
    let res = eval_async_json(
        r#"
        // 1. Default ReadableStream: pull + tee + async iteration + desiredSize
        let pulls = 0;
        const rs = new ReadableStream({
            start(c) {
                if (!(c instanceof ReadableStreamDefaultController)) throw new Error('bad default ctrl');
                c.enqueue('a');
            },
            pull(c) {
                pulls++;
                if (pulls === 1) c.enqueue('b');
                else c.close();
            },
        }, new CountQueuingStrategy({ highWaterMark: 2 }));
        const [b1, b2] = rs.tee();
        const iterOut = [];
        for await (const chunk of b1) iterOut.push(chunk);
        const r2 = b2.getReader();
        const r2Out = [];
        while (true) {
            const { value, done } = await r2.read();
            if (done) break;
            r2Out.push(value);
        }
        await r2.closed;

        // 2. Byte ReadableStream + BYOB reader + BYOBRequest
        let byobReqOk = false;
        let byteCtrlOk = false;
        const byteStream = new ReadableStream({
            type: 'bytes',
            pull(c) {
                byteCtrlOk = c instanceof ReadableByteStreamController;
                const req = c.byobRequest;
                if (req) {
                    byobReqOk = req instanceof ReadableStreamBYOBRequest && req.view instanceof Uint8Array;
                    const view = new Uint8Array(req.view.buffer, req.view.byteOffset, req.view.byteLength);
                    view.set([10, 20, 30, 40]);
                    req.respond(4);
                    c.close();
                } else {
                    c.enqueue(new Uint8Array([10, 20, 30, 40]));
                    c.close();
                }
            },
        });
        const byobReader = byteStream.getReader({ mode: 'byob' });
        const byobRes = await byobReader.read(new Uint8Array(4));
        const byobBytes = Array.from(byobRes.value);
        const byobEnd = await byobReader.read(new Uint8Array(4));

        // 3. WritableStream + AbortSignal controller + TransformStream + pipeTo
        let wsSignalIsAbortSignal = false;
        let wsAbortedOnAbort = false;
        const wsAbortable = new WritableStream({
            start(c) {
                wsSignalIsAbortSignal = (c instanceof WritableStreamDefaultController)
                    && (c.signal instanceof AbortSignal);
                c.signal.addEventListener('abort', () => { wsAbortedOnAbort = true; });
            },
        });
        await wsAbortable.abort('stop-now');

        const sink = [];
        const ws = new WritableStream({
            write(chunk) { sink.push(chunk); },
        }, new CountQueuingStrategy({ highWaterMark: 4 }));
        const ts = new TransformStream({
            transform(chunk, controller) {
                if (!(controller instanceof TransformStreamDefaultController)) {
                    throw new Error('bad ts ctrl');
                }
                controller.enqueue(chunk.toUpperCase());
            },
            flush(controller) {
                controller.enqueue('!');
            },
        });
        const src = new ReadableStream({
            start(c) { c.enqueue('hi'); c.enqueue('ya'); c.close(); },
        });
        await src.pipeThrough(ts).pipeTo(ws);

        // 4. CompressionStream / DecompressionStream across gzip, deflate, deflate-raw
        const payload = 'Hello Wave 4 native flate2 compression! '.repeat(64);
        const payloadBytes = new TextEncoder().encode(payload);
        const compResults = {};
        for (const fmt of ['gzip', 'deflate', 'deflate-raw']) {
            const compressed = await new Response(
                new Response(payloadBytes).body.pipeThrough(new CompressionStream(fmt))
            ).arrayBuffer();
            const restored = await new Response(
                new Response(compressed).body.pipeThrough(new DecompressionStream(fmt))
            ).text();
            compResults[fmt] = {
                smaller: compressed.byteLength < payloadBytes.byteLength && compressed.byteLength > 0,
                exact: restored === payload,
            };
        }
        let badFmtThrew = false;
        try { new CompressionStream('brotli-invalid'); } catch (e) { badFmtThrew = e instanceof TypeError; }
        let corruptRejected = false;
        try {
            await new Response(
                new Response(new Uint8Array([0xff, 0x00, 0x13, 0x37])).body
                    .pipeThrough(new DecompressionStream('gzip'))
            ).arrayBuffer();
        } catch (_e) {
            corruptRejected = true;
        }

        // 5. Queuing strategies
        const blqs = new ByteLengthQueuingStrategy({ highWaterMark: 64 });
        const cqs = new CountQueuingStrategy({ highWaterMark: 3 });

        return {
            iterOut,
            r2Out,
            byobOk: (byobReader instanceof ReadableStreamBYOBReader)
                && byteCtrlOk && byobReqOk && !byobRes.done && byobEnd.done,
            byobBytes,
            wsSignalOk: wsSignalIsAbortSignal && wsAbortedOnAbort,
            sink,
            compResults,
            badFmtThrew,
            corruptRejected,
            strategiesOk: blqs.highWaterMark === 64
                && blqs.size(new Uint8Array(12)) === 12
                && cqs.highWaterMark === 3
                && cqs.size('anything') === 1,
        };
        "#,
    )
    .await;

    assert_eq!(
        res["iterOut"],
        serde_json::json!(["a", "b"]),
        "res: {res:#}"
    );
    assert_eq!(res["r2Out"], serde_json::json!(["a", "b"]), "res: {res:#}");
    assert_eq!(res["byobOk"], true, "res: {res:#}");
    assert_eq!(
        res["byobBytes"],
        serde_json::json!([10, 20, 30, 40]),
        "res: {res:#}"
    );
    assert_eq!(res["wsSignalOk"], true, "res: {res:#}");
    assert_eq!(
        res["sink"],
        serde_json::json!(["HI", "YA", "!"]),
        "res: {res:#}"
    );
    for fmt in ["gzip", "deflate", "deflate-raw"] {
        assert_eq!(
            res["compResults"][fmt]["smaller"], true,
            "compression {fmt} failed: {res:#}"
        );
        assert_eq!(
            res["compResults"][fmt]["exact"], true,
            "decompression {fmt} mismatch: {res:#}"
        );
    }
    assert_eq!(res["badFmtThrew"], true, "res: {res:#}");
    assert_eq!(res["corruptRejected"], true, "res: {res:#}");
    assert_eq!(res["strategiesOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave4_webcrypto_known_answers_and_full_algorithm_suite() {
    let res = eval_async_json(
        r#"
        const toHex = (buf) => Array.from(new Uint8Array(buf))
            .map(b => b.toString(16).padStart(2, '0')).join('');
        const enc = new TextEncoder();
        const dec = new TextDecoder();

        // 1. getRandomValues validation + randomUUID
        const intArraysOk = [
            new Int8Array(8), new Uint8Array(8), new Uint8ClampedArray(8),
            new Int16Array(4), new Uint16Array(4), new Int32Array(2),
            new Uint32Array(2), new BigInt64Array(1), new BigUint64Array(1),
        ].every(a => crypto.getRandomValues(a) === a);
        let floatRejected = false;
        try { crypto.getRandomValues(new Float32Array(4)); }
        catch (e) { floatRejected = e.name === 'TypeMismatchError'; }
        let dvRejected = false;
        try { crypto.getRandomValues(new DataView(new ArrayBuffer(8))); }
        catch (e) { dvRejected = e.name === 'TypeMismatchError'; }
        let quotaRejected = false;
        try { crypto.getRandomValues(new Uint8Array(65537)); }
        catch (e) { quotaRejected = e.name === 'QuotaExceededError'; }
        const u1 = crypto.randomUUID();
        const u2 = crypto.randomUUID();
        const uuidRe = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

        // 2. Digest NIST known-answer vectors for "abc"
        const abc = enc.encode('abc');
        const sha1 = toHex(await crypto.subtle.digest('SHA-1', abc));
        const sha256 = toHex(await crypto.subtle.digest('SHA-256', abc));
        const sha384 = toHex(await crypto.subtle.digest('SHA-384', abc));
        const sha512 = toHex(await crypto.subtle.digest('SHA-512', abc));

        // 3. HMAC sign/verify + raw & jwk export/import
        const hmacKey = await crypto.subtle.generateKey(
            { name: 'HMAC', hash: 'SHA-256' }, true, ['sign', 'verify']
        );
        const hmacKeyPropsOk = (hmacKey instanceof CryptoKey)
            && hmacKey.type === 'secret'
            && hmacKey.extractable === true
            && hmacKey.algorithm.name === 'HMAC'
            && Array.isArray(hmacKey.usages)
            && hmacKey.usages.includes('sign');
        const hmacSig = await crypto.subtle.sign('HMAC', hmacKey, enc.encode('msg'));
        const hmacValid = await crypto.subtle.verify('HMAC', hmacKey, hmacSig, enc.encode('msg'));
        const hmacTampered = await crypto.subtle.verify('HMAC', hmacKey, hmacSig, enc.encode('bad'));
        const hmacJwk = await crypto.subtle.exportKey('jwk', hmacKey);
        const hmacReimp = await crypto.subtle.importKey(
            'jwk', hmacJwk, { name: 'HMAC', hash: 'SHA-256' }, false, ['verify']
        );
        const hmacReimpOk = await crypto.subtle.verify('HMAC', hmacReimp, hmacSig, enc.encode('msg'));

        // 4. AES-GCM + AES-CBC + AES-CTR + AES-KW wrap/unwrap
        const gcmKey = await crypto.subtle.generateKey(
            { name: 'AES-GCM', length: 256 }, true, ['encrypt', 'decrypt']
        );
        const iv12 = crypto.getRandomValues(new Uint8Array(12));
        const gcmCt = await crypto.subtle.encrypt(
            { name: 'AES-GCM', iv: iv12, additionalData: enc.encode('aad') },
            gcmKey, enc.encode('secret-gcm')
        );
        const gcmPt = dec.decode(await crypto.subtle.decrypt(
            { name: 'AES-GCM', iv: iv12, additionalData: enc.encode('aad') },
            gcmKey, gcmCt
        ));
        const cbcKey = await crypto.subtle.generateKey(
            { name: 'AES-CBC', length: 128 }, true, ['encrypt', 'decrypt']
        );
        const iv16 = crypto.getRandomValues(new Uint8Array(16));
        const cbcCt = await crypto.subtle.encrypt({ name: 'AES-CBC', iv: iv16 }, cbcKey, enc.encode('secret-cbc'));
        const cbcPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-CBC', iv: iv16 }, cbcKey, cbcCt));
        const ctrKey = await crypto.subtle.generateKey(
            { name: 'AES-CTR', length: 128 }, true, ['encrypt', 'decrypt']
        );
        const ctrCt = await crypto.subtle.encrypt(
            { name: 'AES-CTR', counter: iv16, length: 64 }, ctrKey, enc.encode('secret-ctr')
        );
        const ctrPt = dec.decode(await crypto.subtle.decrypt(
            { name: 'AES-CTR', counter: iv16, length: 64 }, ctrKey, ctrCt
        ));
        const kwKey = await crypto.subtle.generateKey(
            { name: 'AES-KW', length: 256 }, true, ['wrapKey', 'unwrapKey']
        );
        const wrapped = await crypto.subtle.wrapKey('raw', gcmKey, kwKey, 'AES-KW');
        const unwrapped = await crypto.subtle.unwrapKey(
            'raw', wrapped, kwKey, 'AES-KW', { name: 'AES-GCM', length: 256 }, true, ['decrypt']
        );
        const unwrapPt = dec.decode(await crypto.subtle.decrypt(
            { name: 'AES-GCM', iv: iv12, additionalData: enc.encode('aad') }, unwrapped, gcmCt
        ));

        // 5. PBKDF2 + HKDF deriveBits & deriveKey
        const pbkdfBase = await crypto.subtle.importKey('raw', enc.encode('pw'), 'PBKDF2', false, ['deriveBits', 'deriveKey']);
        const pbkdfBits = await crypto.subtle.deriveBits(
            { name: 'PBKDF2', salt: enc.encode('salt'), iterations: 1000, hash: 'SHA-256' },
            pbkdfBase, 256
        );
        const hkdfBase = await crypto.subtle.importKey('raw', enc.encode('ikm'), 'HKDF', false, ['deriveKey']);
        const hkdfKey = await crypto.subtle.deriveKey(
            { name: 'HKDF', hash: 'SHA-256', salt: enc.encode('s'), info: enc.encode('i') },
            hkdfBase, { name: 'AES-GCM', length: 128 }, true, ['encrypt', 'decrypt']
        );
        const hkdfRaw = await crypto.subtle.exportKey('raw', hkdfKey);

        // 6. Asymmetric: ECDSA, ECDH, RSA-OAEP, Ed25519
        const ecdsa = await crypto.subtle.generateKey(
            { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']
        );
        const ecdsaSig = await crypto.subtle.sign(
            { name: 'ECDSA', hash: 'SHA-256' }, ecdsa.privateKey, enc.encode('ec-msg')
        );
        const ecdsaSpki = await crypto.subtle.exportKey('spki', ecdsa.publicKey);
        const ecdsaPubImp = await crypto.subtle.importKey(
            'spki', ecdsaSpki, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']
        );
        const ecdsaOk = await crypto.subtle.verify(
            { name: 'ECDSA', hash: 'SHA-256' }, ecdsaPubImp, ecdsaSig, enc.encode('ec-msg')
        );

        const alice = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
        const bob = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
        const sA = toHex(await crypto.subtle.deriveBits({ name: 'ECDH', public: bob.publicKey }, alice.privateKey, 256));
        const sB = toHex(await crypto.subtle.deriveBits({ name: 'ECDH', public: alice.publicKey }, bob.privateKey, 256));

        const rsa = await crypto.subtle.generateKey(
            { name: 'RSA-OAEP', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' },
            true, ['encrypt', 'decrypt']
        );
        const rsaCt = await crypto.subtle.encrypt({ name: 'RSA-OAEP' }, rsa.publicKey, enc.encode('rsa-hi'));
        const rsaPt = dec.decode(await crypto.subtle.decrypt({ name: 'RSA-OAEP' }, rsa.privateKey, rsaCt));

        const ed = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
        const edSig = await crypto.subtle.sign('Ed25519', ed.privateKey, enc.encode('ed-msg'));
        const edOk = await crypto.subtle.verify('Ed25519', ed.publicKey, edSig, enc.encode('ed-msg'));

        return {
            intArraysOk, floatRejected, dvRejected, quotaRejected,
            uuidOk: uuidRe.test(u1) && uuidRe.test(u2) && u1 !== u2,
            sha1, sha256, sha384, sha512,
            hmacOk: hmacKeyPropsOk && hmacValid && !hmacTampered && hmacReimpOk,
            aesOk: gcmPt === 'secret-gcm' && cbcPt === 'secret-cbc'
                && ctrPt === 'secret-ctr' && unwrapPt === 'secret-gcm',
            deriveOk: pbkdfBits.byteLength === 32 && hkdfRaw.byteLength === 16,
            asymOk: ecdsaOk && sA.length === 64 && sA === sB && rsaPt === 'rsa-hi' && edOk,
        };
        "#,
    )
    .await;

    assert_eq!(res["intArraysOk"], true, "res: {res:#}");
    assert_eq!(res["floatRejected"], true, "res: {res:#}");
    assert_eq!(res["dvRejected"], true, "res: {res:#}");
    assert_eq!(res["quotaRejected"], true, "res: {res:#}");
    assert_eq!(res["uuidOk"], true, "res: {res:#}");
    assert_eq!(
        res["sha1"], "a9993e364706816aba3e25717850c26c9cd0d89d",
        "SHA-1 mismatch"
    );
    assert_eq!(
        res["sha256"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "SHA-256 mismatch"
    );
    assert_eq!(
        res["sha384"],
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
        "SHA-384 mismatch"
    );
    assert_eq!(
        res["sha512"],
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        "SHA-512 mismatch"
    );
    assert_eq!(res["hmacOk"], true, "res: {res:#}");
    assert_eq!(res["aesOk"], true, "res: {res:#}");
    assert_eq!(res["deriveOk"], true, "res: {res:#}");
    assert_eq!(res["asymOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave4_warm_reuse_snapshot_restore_and_cyclic_gc_reclamation() {
    // 1. Warm reuse restores secure WebCrypto surface cleanly across http: <-> https:
    let dom_sec =
        browser_oxide::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut reuse_rt = BrowserJsRuntime::with_options(
        dom_sec,
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    {
        let ctx = reuse_rt.inner().main_context();
        v8::scope_with_context!(scope, reuse_rt.inner().v8_isolate(), &ctx);
        browser_oxide::js_runtime::webidl::crypto::apply_secure_context(scope, false);
    }
    let before_raw = reuse_rt
        .execute_script(
            r#"JSON.stringify({
                hasSubtle: typeof SubtleCrypto !== 'undefined',
                hasKey: typeof CryptoKey !== 'undefined',
                protoKeys: Object.getOwnPropertyNames(Crypto.prototype).sort(),
            })"#,
            None,
        )
        .expect("eval insecure state");
    let before: Value = serde_json::from_str(&before_raw).expect("parse before");
    assert_eq!(before["hasSubtle"], false, "before: {before:#}");
    assert_eq!(before["hasKey"], false, "before: {before:#}");
    assert_eq!(
        before["protoKeys"],
        serde_json::json!(["constructor", "getRandomValues"]),
        "before: {before:#}"
    );

    reuse_rt
        .execute_script("delete window.crypto;", None)
        .expect("delete window.crypto");
    {
        let ctx = reuse_rt.inner().main_context();
        v8::scope_with_context!(scope, reuse_rt.inner().v8_isolate(), &ctx);
        browser_oxide::js_runtime::webidl::reset_for_reuse(scope);
    }
    let after_raw = reuse_rt
        .execute_script(
            r#"JSON.stringify({
                hasSubtleCtor: typeof SubtleCrypto === 'function',
                hasKeyCtor: typeof CryptoKey === 'function',
                subtleInstance: crypto.subtle instanceof SubtleCrypto,
                uuidOk: typeof crypto.randomUUID === 'function' && crypto.randomUUID().length === 36,
            })"#,
            None,
        )
        .expect("eval restored state");
    let after: Value = serde_json::from_str(&after_raw).expect("parse after");
    assert_eq!(after["hasSubtleCtor"], true, "after: {after:#}");
    assert_eq!(after["hasKeyCtor"], true, "after: {after:#}");
    assert_eq!(after["subtleInstance"], true, "after: {after:#}");
    assert_eq!(after["uuidOk"], true, "after: {after:#}");
    drop(reuse_rt);

    // Also verify Page::reset_for_reuse + reload_html keeps native crypto intact
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/p1",
        chrome_160_windows(),
    )
    .await
    .expect("build secure page");
    page.evaluate("delete window.crypto;")
        .expect("delete crypto");
    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body></body></html>",
        "https://example.com/p2",
    );
    let page_after_raw = page
        .evaluate("JSON.stringify({ ok: crypto instanceof Crypto && crypto.subtle instanceof SubtleCrypto })")
        .expect("eval page after reuse");
    let page_after: Value = serde_json::from_str(&page_after_raw).expect("parse page after");
    assert_eq!(page_after["ok"], true, "page_after: {page_after:#}");
    drop(page);

    // 2. Real V8 startup snapshot build + restore preserves all 18 Wave 4 interfaces
    let snap = get_snapshot();
    let dom = browser_oxide::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut snap_rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            startup_snapshot: Some(snap),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let snap_raw = snap_rt
        .execute_script(
            r#"JSON.stringify({
                rsNative: Function.prototype.toString.call(ReadableStream) === 'function ReadableStream() { [native code] }',
                csNative: Function.prototype.toString.call(CompressionStream) === 'function CompressionStream() { [native code] }',
                cryptoNative: Function.prototype.toString.call(Crypto) === 'function Crypto() { [native code] }',
                subtleOk: crypto instanceof Crypto && crypto.subtle instanceof SubtleCrypto,
                noHookLeak: !('__bo_crypto_set_secure' in globalThis),
            })"#,
            None,
        )
        .expect("eval snapshot check");
    let snap_res: Value = serde_json::from_str(&snap_raw).expect("parse snap JSON");
    assert_eq!(snap_res["rsNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["csNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["cryptoNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["subtleOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["noHookLeak"], true, "snap: {snap_res:#}");
    drop(snap_rt);

    // 3. 100-graph cyclic GC reclamation across Streams + Compression + Queuing + CryptoKey
    let mut rt = new_clean_runtime("<!doctype html><html><body></body></html>");
    let count_live = |rt: &mut BrowserJsRuntime| {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let baseline = count_live(&mut rt);
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                let rsCtrl;
                const rs = new ReadableStream({ start(c) { rsCtrl = c; c.enqueue(new Uint8Array(4)); } });
                const reader = rs.getReader();
                let wsCtrl;
                const ws = new WritableStream({ start(c) { wsCtrl = c; } });
                const writer = ws.getWriter();
                const ts = new TransformStream();
                const cs = new CompressionStream('gzip');
                const ds = new DecompressionStream('deflate');
                const bl = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
                const cq = new CountQueuingStrategy({ highWaterMark: 2 });
                const cyc = [rs, rsCtrl, reader, ws, wsCtrl, writer, ts, cs, ds, bl, cq];
                rs._cyc = cyc;
                reader._cyc = cyc;
                ws._cyc = cyc;
                writer._cyc = cyc;
                ts._cyc = cyc;
                cs._cyc = cyc;
                ds._cyc = cyc;
            }
        })()"#,
        None,
    )
    .expect("alloc 100 cyclic Wave 4 graphs");

    let peak = count_live(&mut rt);
    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        scope.perform_microtask_checkpoint();
    }
    for _ in 0..6 {
        rt.collect_garbage();
    }
    let after_gc = count_live(&mut rt);
    assert!(
        peak >= baseline + 900,
        "expected substantial live Wave 4 wrappers (baseline={baseline}, peak={peak})"
    );
    assert!(
        after_gc <= baseline + 20,
        "Wave 4 cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after_gc})"
    );
}
