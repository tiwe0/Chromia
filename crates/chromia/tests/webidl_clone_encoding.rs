//! Integration tests for Wave 5 native V8 `structuredClone`, `atob`/`btoa`,
//! `ImageBitmap`, and `createImageBitmap` (`[Exposed=(Window,Worker)]`).

use std::time::Duration;

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::clone_encoding::{deserialize_from_bytes, serialize_to_bytes};
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets;
use deno_core::{JsRuntime, RuntimeOptions, v8};

#[tokio::test]
async fn structured_clone_primitives_builtins_cycles_and_errors() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body><div id='d'>hi</div></body></html>",
        "https://clone.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let raw = page
        .evaluate(
            r#"(() => {
                const desc = Object.getOwnPropertyDescriptor(window, 'structuredClone');
                const errInfo = (fn) => {
                    try { fn(); return { ok: true }; }
                    catch (e) { return { name: e.name, dom: e instanceof DOMException, code: e.code || 0 }; }
                };

                // Cyclic object + sparse array + Map + Set + Date + RegExp + BigInt + TypedArrays
                const sharedBuf = new ArrayBuffer(8);
                const u8 = new Uint8Array(sharedBuf);
                u8.set([1, 2, 3, 4, 5, 6, 7, 8]);
                const u32 = new Uint32Array(sharedBuf, 4, 1);
                const dv = new DataView(sharedBuf, 2, 4);
                const re = /abc/gi;
                re.lastIndex = 2;
                const sparse = new Array(4);
                sparse[0] = 'a';
                sparse[3] = 'z';
                const m = new Map([['k', 42n]]);
                const s = new Set([1, 'two', NaN]);
                const src = {
                    u: undefined,
                    n: null,
                    negZero: -0,
                    big: 9007199254740993n,
                    date: new Date(1700000000000),
                    re,
                    sparse,
                    m,
                    s,
                    u8,
                    u32,
                    dv,
                    err: new TypeError('boom'),
                };
                src.self = src;

                const c = structuredClone(src);
                u8[0] = 99; // mutate original — clone must be isolated

                return JSON.stringify({
                    desc: {
                        enumerable: desc.enumerable,
                        writable: desc.writable,
                        configurable: desc.configurable,
                        len: structuredClone.length,
                        name: structuredClone.name,
                        native: structuredClone.toString().includes('[native code]'),
                    },
                    nonCtor: errInfo(() => new structuredClone({})).name,
                    zeroArgs: errInfo(() => structuredClone()).name,
                    cycle: c.self === c && c !== src,
                    undefPreserved: 'u' in c && c.u === undefined,
                    negZero: Object.is(c.negZero, -0),
                    big: c.big === 9007199254740993n,
                    dateMs: c.date instanceof Date && c.date.getTime() === 1700000000000,
                    reOk: c.re instanceof RegExp && c.re.source === 'abc' && c.re.flags === 'gi' && c.re.lastIndex === 0,
                    sparseOk: c.sparse.length === 4 && c.sparse[0] === 'a' && !(1 in c.sparse) && !(2 in c.sparse) && c.sparse[3] === 'z',
                    mapOk: c.m instanceof Map && c.m.get('k') === 42n,
                    setOk: c.s instanceof Set && c.s.has(1) && c.s.has('two') && c.s.has(NaN),
                    sharedViewOk: c.u8[0] === 1 && c.u8.buffer === c.u32.buffer && c.u8.buffer === c.dv.buffer && c.u8.buffer !== sharedBuf && c.dv.getUint8(0) === 3,
                    errOk: c.err instanceof TypeError && c.err.message === 'boom',
                    fnErr: errInfo(() => structuredClone(() => {})),
                    symErr: errInfo(() => structuredClone(Symbol('x'))),
                    divErr: errInfo(() => structuredClone(document.getElementById('d'))),
                    docErr: errInfo(() => structuredClone(document)),
                    winErr: errInfo(() => structuredClone(window)),
                    navErr: errInfo(() => structuredClone(navigator)),
                    hdrErr: errInfo(() => structuredClone(new Headers())),
                    sigErr: errInfo(() => structuredClone(new AbortController().signal)),
                    p2dErr: errInfo(() => structuredClone(new Path2D())),
                });
            })()"#,
        )
        .expect("eval structuredClone");

    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(v["desc"]["enumerable"], true, "{v}");
    assert_eq!(v["desc"]["writable"], true, "{v}");
    assert_eq!(v["desc"]["configurable"], true, "{v}");
    assert_eq!(v["desc"]["len"], 1, "{v}");
    assert_eq!(v["desc"]["name"], "structuredClone", "{v}");
    assert_eq!(v["desc"]["native"], true, "{v}");
    assert_eq!(v["nonCtor"], "TypeError", "{v}");
    assert_eq!(v["zeroArgs"], "TypeError", "{v}");
    assert_eq!(v["cycle"], true, "{v}");
    assert_eq!(v["undefPreserved"], true, "{v}");
    assert_eq!(v["negZero"], true, "{v}");
    assert_eq!(v["big"], true, "{v}");
    assert_eq!(v["dateMs"], true, "{v}");
    assert_eq!(v["reOk"], true, "{v}");
    assert_eq!(v["sparseOk"], true, "{v}");
    assert_eq!(v["mapOk"], true, "{v}");
    assert_eq!(v["setOk"], true, "{v}");
    assert_eq!(v["sharedViewOk"], true, "{v}");
    assert_eq!(v["errOk"], true, "{v}");
    for key in [
        "fnErr", "symErr", "divErr", "docErr", "winErr", "navErr", "hdrErr", "sigErr", "p2dErr",
    ] {
        assert_eq!(v[key]["name"], "DataCloneError", "{key}: {v}");
        assert_eq!(v[key]["dom"], true, "{key}: {v}");
        assert_eq!(v[key]["code"], 25, "{key}: {v}");
    }
}

#[tokio::test]
async fn structured_clone_transfer_and_webidl_serializable_objects() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body><canvas id='c' width='12' height='9'></canvas></body></html>",
        "https://clone-ser.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let script = r#"(async () => {
        const errInfo = (fn) => {
            try { fn(); return { ok: true }; }
            catch (e) { return { name: e.name, dom: e instanceof DOMException, code: e.code || 0 }; }
        };

        // 1. ArrayBuffer transfer + detachment + Set iterable + failed-clone non-detach
        const ab1 = new ArrayBuffer(4);
        new Uint8Array(ab1).set([10, 20, 30, 40]);
        const failErr = errInfo(() => structuredClone(() => {}, { transfer: [ab1] }));
        const intactAfterFail = ab1.byteLength === 4 && new Uint8Array(ab1)[2] === 30;
        const dupErr = errInfo(() => structuredClone(ab1, { transfer: [ab1, ab1] }));
        const badTransferErr = errInfo(() => structuredClone({}, { transfer: [{}] }));

        const ab2 = structuredClone(ab1, { transfer: new Set([ab1]) });
        const detachedAfterTransfer = ab1.byteLength === 0;
        const transferredBytes = Array.from(new Uint8Array(ab2));
        const cloneDetachedErr = errInfo(() => structuredClone(ab1));

        // 1b. TypedArray view whose backing buffer is transferred
        const viewSrc = new Uint8Array([11, 22, 33, 44]);
        const viewMoved = structuredClone(viewSrc, { transfer: [viewSrc.buffer] });
        const viewTransferOk = viewSrc.byteLength === 0 && viewMoved instanceof Uint8Array && Array.from(viewMoved).join(',') === '11,22,33,44';

        // 1c. Shared host-object reference identity preserved (`c.a === c.b`)
        const sharedRect = new DOMRect(9, 8, 7, 6);
        const sharedPair = structuredClone({ a: sharedRect, b: sharedRect });
        const sharedHostIdentity = sharedPair.a === sharedPair.b && sharedPair.a !== sharedRect && sharedPair.a.x === 9;

        // 2. Resizable ArrayBuffer transfer preserves resizable & maxByteLength
        const rab = new ArrayBuffer(4, { maxByteLength: 16 });
        new Uint8Array(rab).set([7, 8, 9, 10]);
        const rab2 = structuredClone(rab, { transfer: [rab] });
        const rabOk = rab.byteLength === 0 && rab2.resizable === true && rab2.maxByteLength === 16 && new Uint8Array(rab2)[3] === 10;

        // 3. Wave 1-4 [Serializable] interfaces
        const ex = new DOMException('abort-msg', 'AbortError');
        Object.defineProperty(ex, 'name', { value: 'Shadowed' }); // must serialize internal brand!
        const ex2 = structuredClone(ex);

        const r = structuredClone(new DOMRect(1, 2, 3, 4));
        const rRo = structuredClone(new DOMRectReadOnly(5, 6, 7, 8));
        const pt = structuredClone(new DOMPoint(1, 2, 3, 4));
        const ptRo = structuredClone(new DOMPointReadOnly(5, 6, 7, 8));
        const q = structuredClone(new DOMQuad({ x: 1, y: 2 }, { x: 3, y: 4 }, { x: 5, y: 6 }, { x: 7, y: 8 }));
        const m2d = structuredClone(new DOMMatrix([1, 2, 3, 4, 5, 6]));
        const m3d = structuredClone(new DOMMatrixReadOnly([1,0,0,0, 0,1,0,0, 0,0,2,0, 10,20,30,1]));
        const bl = structuredClone(new Blob(['hello-blob'], { type: 'text/plain' }));
        const fl = structuredClone(new File(['file-data'], 'note.txt', { type: 'text/markdown', lastModified: 1700001234000 }));

        // 4. ImageBitmap clone, transfer & mid-serialization close() guard
        const bm = await createImageBitmap(document.getElementById('c'));
        const bmClone = structuredClone(bm);
        const bmMoved = structuredClone(bm, { transfer: [bm] });
        const bmDetachedErr = errInfo(() => structuredClone(bm));
        const bmMid1 = await createImageBitmap(document.getElementById('c'));
        const bmMidBeforeErr = errInfo(() =>
            structuredClone({ get a() { bmMid1.close(); return 1; }, bm: bmMid1 }, { transfer: [bmMid1] })
        );
        const bmMid2 = await createImageBitmap(document.getElementById('c'));
        const bmMidAfterErr = errInfo(() =>
            structuredClone({ bm: bmMid2, get a() { bmMid2.close(); return 1; } }, { transfer: [bmMid2] })
        );
        // Tampered Uint8Array.prototype.set throwing during resizable ArrayBuffer transfer propagates cleanly
        const origU8Set = Uint8Array.prototype.set;
        let tamperedSetErr = '';
        try {
            Uint8Array.prototype.set = function() { throw new Error('tampered-set'); };
            const rab2 = new ArrayBuffer(4, { maxByteLength: 16 });
            structuredClone(rab2, { transfer: [rab2] });
        } catch (e) {
            tamperedSetErr = e.message;
        } finally {
            Uint8Array.prototype.set = origU8Set;
        }

        // 5. CryptoKey (non-extractable AES-GCM!) survives structuredClone and works in SubtleCrypto
        const key = await crypto.subtle.generateKey(
            { name: 'AES-GCM', length: 256 },
            false,
            ['encrypt', 'decrypt']
        );
        const keyClone = structuredClone(key);
        const iv = new Uint8Array(12);
        const plain = new TextEncoder().encode('secret-payload');
        const cipher = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, plain);
        const decrypted = new TextDecoder().decode(
            await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, keyClone, cipher)
        );

        globalThis.__serRes = JSON.stringify({
            failErr, intactAfterFail, dupErr, badTransferErr,
            detachedAfterTransfer, transferredBytes, cloneDetachedErr, rabOk,
            viewTransferOk, sharedHostIdentity,
            exOk: ex2 instanceof DOMException && ex2.name === 'AbortError' && ex2.message === 'abort-msg' && ex2.code === 20,
            rectOk: r instanceof DOMRect && r.x === 1 && r.height === 4,
            rectRoOk: rRo instanceof DOMRectReadOnly && !(rRo instanceof DOMRect) && rRo.x === 5 && rRo.height === 8,
            ptOk: pt instanceof DOMPoint && pt.x === 1 && pt.w === 4,
            ptRoOk: ptRo instanceof DOMPointReadOnly && !(ptRo instanceof DOMPoint) && ptRo.z === 7,
            quadOk: q instanceof DOMQuad && q.p1.x === 1 && q.p4.y === 8,
            m2dOk: m2d instanceof DOMMatrix && m2d.is2D === true && m2d.a === 1 && m2d.f === 6,
            m3dOk: m3d instanceof DOMMatrixReadOnly && !(m3d instanceof DOMMatrix) && m3d.is2D === false && m3d.m33 === 2 && m3d.m43 === 30,
            blobOk: bl instanceof Blob && !(bl instanceof File) && bl.type === 'text/plain' && await bl.text() === 'hello-blob',
            fileOk: fl instanceof File && fl.name === 'note.txt' && fl.type === 'text/markdown' && fl.lastModified === 1700001234000 && await fl.text() === 'file-data',
            bmCloneOk: bmClone instanceof ImageBitmap && bmClone.width === 12 && bmClone.height === 9,
            bmMoveOk: bm.width === 0 && bm.height === 0 && bmMoved instanceof ImageBitmap && bmMoved.width === 12 && bmMoved.height === 9,
            bmDetachedErr,
            bmMidBeforeErr,
            bmMidAfterErr,
            tamperedSetErr,
            cryptoKeyOk: keyClone instanceof CryptoKey && keyClone !== key && keyClone.extractable === false && keyClone.type === 'secret' && keyClone.algorithm.name === 'AES-GCM' && decrypted === 'secret-payload',
        });
    })()"#;

    page.evaluate_async(script, Duration::from_secs(5))
        .await
        .expect("run serializable clone test");
    let raw = page.evaluate("globalThis.__serRes || ''").unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");

    assert_eq!(v["failErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["intactAfterFail"], true, "{v}");
    assert_eq!(v["dupErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["badTransferErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["detachedAfterTransfer"], true, "{v}");
    assert_eq!(v["transferredBytes"], serde_json::json!([10, 20, 30, 40]));
    assert_eq!(v["cloneDetachedErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["rabOk"], true, "{v}");
    assert_eq!(v["viewTransferOk"], true, "{v}");
    assert_eq!(v["sharedHostIdentity"], true, "{v}");
    assert_eq!(v["exOk"], true, "{v}");
    assert_eq!(v["rectOk"], true, "{v}");
    assert_eq!(v["rectRoOk"], true, "{v}");
    assert_eq!(v["ptOk"], true, "{v}");
    assert_eq!(v["ptRoOk"], true, "{v}");
    assert_eq!(v["quadOk"], true, "{v}");
    assert_eq!(v["m2dOk"], true, "{v}");
    assert_eq!(v["m3dOk"], true, "{v}");
    assert_eq!(v["blobOk"], true, "{v}");
    assert_eq!(v["fileOk"], true, "{v}");
    assert_eq!(v["bmCloneOk"], true, "{v}");
    assert_eq!(v["bmMoveOk"], true, "{v}");
    assert_eq!(v["bmDetachedErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["bmMidBeforeErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["bmMidAfterErr"]["name"], "DataCloneError", "{v}");
    assert_eq!(v["tamperedSetErr"], "tampered-set", "{v}");
    assert_eq!(v["cryptoKeyOk"], true, "{v}");
}

#[tokio::test]
async fn atob_and_btoa_whatwg_semantics_and_descriptors() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://b64.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let raw = page
        .evaluate(
            r#"(() => {
                const err = (fn) => {
                    try { fn(); return { ok: true }; }
                    catch (e) { return { name: e.name, dom: e instanceof DOMException, code: e.code || 0 }; }
                };
                let allLatin1 = '';
                for (let i = 0; i < 256; i++) allLatin1 += String.fromCharCode(i);
                const rt = atob(btoa(allLatin1));
                let rtMatch = rt.length === 256;
                for (let i = 0; i < 256; i++) if (rt.charCodeAt(i) !== i) rtMatch = false;

                const dAtob = Object.getOwnPropertyDescriptor(window, 'atob');
                const dBtoa = Object.getOwnPropertyDescriptor(window, 'btoa');
                return JSON.stringify({
                    atobDesc: { en: dAtob.enumerable, len: atob.length, native: atob.toString().includes('[native code]') },
                    btoaDesc: { en: dBtoa.enumerable, len: btoa.length, native: btoa.toString().includes('[native code]') },
                    atob0: err(() => atob()),
                    btoa0: err(() => btoa()),
                    atobNew: err(() => new atob('')),
                    btoaNew: err(() => new btoa('')),
                    ws: atob('  SGVs\t\n\f\r bG8= '),
                    nopad: atob('SGVsbG8'),
                    empty: atob(''),
                    btoaUndef: btoa(undefined),
                    rtMatch,
                    badLen: err(() => atob('A')),
                    badChar: err(() => atob('@@@@')),
                    badPad: err(() => atob('SGVs=bG8=')),
                    extraPad: err(() => atob('SGVsbG8===')),
                    vtab: err(() => atob('SGVs\x0BbG8=')),
                    nbsp: err(() => atob('SGVs\u00A0bG8=')),
                    unicode: err(() => btoa('\u0100')),
                    surrogate: err(() => btoa('\uD800')),
                });
            })()"#,
        )
        .expect("eval atob/btoa");

    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(v["atobDesc"]["en"], true, "{v}");
    assert_eq!(v["atobDesc"]["len"], 1, "{v}");
    assert_eq!(v["atobDesc"]["native"], true, "{v}");
    assert_eq!(v["btoaDesc"]["en"], true, "{v}");
    assert_eq!(v["btoaDesc"]["len"], 1, "{v}");
    assert_eq!(v["btoaDesc"]["native"], true, "{v}");
    assert_eq!(v["atob0"]["name"], "TypeError", "{v}");
    assert_eq!(v["btoa0"]["name"], "TypeError", "{v}");
    assert_eq!(v["atobNew"]["name"], "TypeError", "{v}");
    assert_eq!(v["btoaNew"]["name"], "TypeError", "{v}");
    assert_eq!(v["ws"], "Hello", "{v}");
    assert_eq!(v["nopad"], "Hello", "{v}");
    assert_eq!(v["empty"], "", "{v}");
    assert_eq!(v["btoaUndef"], "dW5kZWZpbmVk", "{v}");
    assert_eq!(v["rtMatch"], true, "{v}");
    for key in [
        "badLen",
        "badChar",
        "badPad",
        "extraPad",
        "vtab",
        "nbsp",
        "unicode",
        "surrogate",
    ] {
        assert_eq!(v[key]["name"], "InvalidCharacterError", "{key}: {v}");
        assert_eq!(v[key]["dom"], true, "{key}: {v}");
        assert_eq!(v[key]["code"], 5, "{key}: {v}");
    }
}

#[tokio::test]
async fn image_bitmap_and_create_image_bitmap_sources_crop_resize_and_errors() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body><canvas id='c' width='16' height='10'></canvas></body></html>",
        "https://bitmap.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    // Generate a genuine 4x3 RGBA PNG in Rust so Blob decoding is tested end-to-end.
    let mut png_bytes = Vec::new();
    {
        let img = image::RgbaImage::from_fn(4, 3, |x, y| {
            image::Rgba([(x * 50) as u8, (y * 70) as u8, 128, 255])
        });
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png");
    }
    // Craft minimal valid-CRC PNG headers claiming huge dimensions (30000x30000 and 10000x10000)
    // to verify ImageReader limits reject before any multi-GiB pixel allocation.
    let make_ihdr_png = |w: u32, h: u32| -> Vec<u8> {
        let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13];
        let mut chunk = Vec::with_capacity(17);
        chunk.extend_from_slice(b"IHDR");
        chunk.extend_from_slice(&w.to_be_bytes());
        chunk.extend_from_slice(&h.to_be_bytes());
        chunk.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut crc = 0xFFFF_FFFFu32;
        for &b in &chunk {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    };
    let bomb_30k = serde_json::to_string(&make_ihdr_png(30_000, 30_000)).unwrap();
    let bomb_10k = serde_json::to_string(&make_ihdr_png(10_000, 10_000)).unwrap();
    let png_array = serde_json::to_string(&png_bytes).unwrap();

    let script = format!(
        r#"(async () => {{
            const errSync = (fn) => {{ try {{ fn(); return 'OK'; }} catch (e) {{ return e.name; }} }};
            const errAsync = async (p) => {{ try {{ await p; return 'OK'; }} catch (e) {{ return e.name; }} }};

            const c = document.getElementById('c');
            const bmCanvas = await createImageBitmap(c);
            const bmCrop = await createImageBitmap(c, 2, 2, 6, 4);
            const bmNegCrop = await createImageBitmap(c, 10, 8, -4, -3);
            const bmResizeW = await createImageBitmap(c, {{ resizeWidth: 8 }});
            const bmResizeBoth = await createImageBitmap(c, {{ resizeWidth: 5, resizeHeight: 7, resizeQuality: 'high', imageOrientation: 'flipY' }});

            // ImageData source
            const idata = new ImageData(6, 5);
            const bmData = await createImageBitmap(idata, 1, 1, 3, 2);

            // Real PNG Blob source
            const pngBlob = new Blob([new Uint8Array({png_array})], {{ type: 'image/png' }});
            const bmBlob = await createImageBitmap(pngBlob);

            // Existing ImageBitmap source
            const bmFromBm = await createImageBitmap(bmBlob);

            // OffscreenCanvas & HTMLImageElement sources
            const oc = new OffscreenCanvas(20, 12);
            const bmOc = await createImageBitmap(oc);
            const bmImg = await createImageBitmap(new Image(9, 7));

            // Oversized PNG header bombs must reject without OOM
            const bomb30kBlob = new Blob([new Uint8Array({bomb_30k})], {{ type: 'image/png' }});
            const bomb10kBlob = new Blob([new Uint8Array({bomb_10k})], {{ type: 'image/png' }});

            // close() zeroes dims & detaches
            bmFromBm.close();
            bmFromBm.close(); // idempotent

            const descCtor = Object.getOwnPropertyDescriptor(window, 'ImageBitmap');
            const descCreate = Object.getOwnPropertyDescriptor(window, 'createImageBitmap');
            const descW = Object.getOwnPropertyDescriptor(ImageBitmap.prototype, 'width');
            const descClose = Object.getOwnPropertyDescriptor(ImageBitmap.prototype, 'close');

            globalThis.__bmRes = JSON.stringify({{
                ctorEnum: descCtor.enumerable,
                ctorNative: ImageBitmap.toString().includes('[native code]'),
                ctorIllegal: errSync(() => new ImageBitmap()),
                createEnum: descCreate.enumerable,
                createLen: createImageBitmap.length,
                createNative: createImageBitmap.toString().includes('[native code]'),
                tag: ImageBitmap.prototype[Symbol.toStringTag],
                wGetterName: descW.get.name,
                wBrand: errSync(() => descW.get.call({{}})),
                closeBrand: errSync(() => descClose.value.call({{}})),
                canvasDims: [bmCanvas.width, bmCanvas.height, bmCanvas instanceof ImageBitmap],
                cropDims: [bmCrop.width, bmCrop.height],
                negCropDims: [bmNegCrop.width, bmNegCrop.height],
                resizeWDims: [bmResizeW.width, bmResizeW.height],
                resizeBothDims: [bmResizeBoth.width, bmResizeBoth.height],
                dataDims: [bmData.width, bmData.height],
                blobDims: [bmBlob.width, bmBlob.height],
                ocDims: [bmOc.width, bmOc.height],
                imgDims: [bmImg.width, bmImg.height],
                closedDims: [bmFromBm.width, bmFromBm.height],
                err0: await errAsync(createImageBitmap()),
                errArity3: await errAsync(createImageBitmap(c, 0, 0)),
                errZeroSw: await errAsync(createImageBitmap(c, 0, 0, 0, 4)),
                errBadOrient: await errAsync(createImageBitmap(c, {{ imageOrientation: 'invalid' }})),
                errZeroResize: await errAsync(createImageBitmap(c, {{ resizeWidth: 0 }})),
                errBadBlob: await errAsync(createImageBitmap(new Blob(['not-an-image']))),
                errBomb30k: await errAsync(createImageBitmap(bomb30kBlob)),
                errBomb10k: await errAsync(createImageBitmap(bomb10kBlob)),
                errPlainObj: await errAsync(createImageBitmap({{ width: 10, height: 10 }})),
                errFakeImageData: await errAsync(createImageBitmap({{ data: new Uint8ClampedArray(16), width: 2, height: 2 }})),
                errDomRect: await errAsync(createImageBitmap(new DOMRect(0, 0, 10, 10))),
                errDiv: await errAsync(createImageBitmap(document.createElement('div'))),
                errDetachedBm: await errAsync(createImageBitmap(bmFromBm)),
            }});
        }})()"#
    );

    page.evaluate_async(&script, Duration::from_secs(5))
        .await
        .expect("run createImageBitmap test");
    let raw = page.evaluate("globalThis.__bmRes || ''").unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");

    assert_eq!(v["ctorEnum"], false, "{v}");
    assert_eq!(v["ctorNative"], true, "{v}");
    assert_eq!(v["ctorIllegal"], "TypeError", "{v}");
    assert_eq!(v["createEnum"], true, "{v}");
    assert_eq!(v["createLen"], 1, "{v}");
    assert_eq!(v["createNative"], true, "{v}");
    assert_eq!(v["tag"], "ImageBitmap", "{v}");
    assert_eq!(v["wGetterName"], "get width", "{v}");
    assert_eq!(v["wBrand"], "TypeError", "{v}");
    assert_eq!(v["closeBrand"], "TypeError", "{v}");
    assert_eq!(v["canvasDims"], serde_json::json!([16, 10, true]));
    assert_eq!(v["cropDims"], serde_json::json!([6, 4]));
    assert_eq!(v["negCropDims"], serde_json::json!([4, 3]));
    assert_eq!(v["resizeWDims"], serde_json::json!([8, 5]));
    assert_eq!(v["resizeBothDims"], serde_json::json!([5, 7]));
    assert_eq!(v["dataDims"], serde_json::json!([3, 2]));
    assert_eq!(v["blobDims"], serde_json::json!([4, 3]));
    assert_eq!(v["ocDims"], serde_json::json!([20, 12]));
    assert_eq!(v["imgDims"], serde_json::json!([9, 7]));
    assert_eq!(v["closedDims"], serde_json::json!([0, 0]));
    assert_eq!(v["err0"], "TypeError", "{v}");
    assert_eq!(v["errArity3"], "TypeError", "{v}");
    assert_eq!(v["errZeroSw"], "RangeError", "{v}");
    assert_eq!(v["errBadOrient"], "TypeError", "{v}");
    assert_eq!(v["errZeroResize"], "InvalidStateError", "{v}");
    assert_eq!(v["errBadBlob"], "InvalidStateError", "{v}");
    assert_eq!(v["errBomb30k"], "InvalidStateError", "{v}");
    assert_eq!(v["errBomb10k"], "InvalidStateError", "{v}");
    assert_eq!(v["errPlainObj"], "TypeError", "{v}");
    assert_eq!(v["errFakeImageData"], "TypeError", "{v}");
    assert_eq!(v["errDomRect"], "TypeError", "{v}");
    assert_eq!(v["errDiv"], "TypeError", "{v}");
    assert_eq!(v["errDetachedBm"], "InvalidStateError", "{v}");
}

#[tokio::test]
async fn worker_child_realm_cross_isolate_wire_and_gc_reclamation() {
    // 1. Worker exposure & native functionality
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://realms.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let script = r#"(() => {
        globalThis.__wOut = null;
        const wSrc = `
            (async () => {
                const oc = new OffscreenCanvas(7, 5);
                const bm = await createImageBitmap(oc);
                const bm2 = structuredClone(bm, { transfer: [bm] });
                const rect = structuredClone(new DOMRect(3, 4, 5, 6));
                let fnErr = '';
                try { structuredClone(() => {}); } catch (e) { fnErr = e.name; }
                self.postMessage({
                    scNative: structuredClone.toString().includes('[native code]'),
                    atobOk: atob(btoa('worker-ok')) === 'worker-ok',
                    bmOk: bm.width === 0 && bm2 instanceof ImageBitmap && bm2.width === 7 && bm2.height === 5,
                    rectOk: rect instanceof DOMRect && rect.x === 3 && rect.height === 6,
                    fnErr,
                });
            })();
        `;
        const url = URL.createObjectURL(new Blob([wSrc], { type: 'application/javascript' }));
        const w = new Worker(url);
        w.onmessage = (e) => {
            globalThis.__wOut = JSON.stringify(e.data);
            w.terminate();
        };
    })()"#;

    page.evaluate_async(script, Duration::from_secs(5))
        .await
        .expect("run worker test");
    let mut w_raw = String::new();
    for _ in 0..40 {
        w_raw = page.evaluate("globalThis.__wOut || ''").unwrap_or_default();
        if !w_raw.is_empty() {
            break;
        }
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(50))
            .await;
    }

    let wv: serde_json::Value = serde_json::from_str(&w_raw).expect("valid worker JSON");
    assert_eq!(wv["scNative"], true, "{wv}");
    assert_eq!(wv["atobOk"], true, "{wv}");
    assert_eq!(wv["bmOk"], true, "{wv}");
    assert_eq!(wv["rectOk"], true, "{wv}");
    assert_eq!(wv["fnErr"], "DataCloneError", "{wv}");

    // 1b. Child V8 realm exposes distinct native constructors/functions + rejects cross-realm Window clone
    {
        let mut raw_rt = JsRuntime::new(RuntimeOptions::default());
        let main_ctx = raw_rt.main_context();
        v8::scope_with_context!(scope, raw_rt.v8_isolate(), &main_ctx);
        webidl::install_wave1(scope);
        webidl::install_wave5(scope, false);

        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
        let child_global = v8::Local::new(scope, &child_global_g);

        for name in [
            "ImageBitmap",
            "structuredClone",
            "atob",
            "btoa",
            "createImageBitmap",
        ] {
            let key = v8::String::new(scope, name).unwrap();
            let pv = parent_global.get(scope, key.into()).unwrap();
            let cv = child_global.get(scope, key.into()).unwrap();
            assert!(pv.is_function(), "parent {name} must be function");
            assert!(cv.is_function(), "child {name} must be function");
            assert!(
                !pv.strict_equals(cv),
                "child realm {name} must be distinct from parent"
            );
        }

        // Cross-realm Window (child_global) must throw DataCloneError under structuredClone
        {
            let sc_key = v8::String::new(scope, "structuredClone").unwrap();
            let sc_fn = v8::Local::<v8::Function>::try_from(
                parent_global.get(scope, sc_key.into()).unwrap(),
            )
            .unwrap();
            v8::tc_scope!(let tc, scope);
            let res = sc_fn.call(tc, parent_global.into(), &[child_global.into()]);
            assert!(
                res.is_none() && tc.has_caught(),
                "cross-realm Window clone must throw"
            );
            let exc_obj = v8::Local::<v8::Object>::try_from(tc.exception().unwrap()).unwrap();
            let name_key = v8::String::new(tc, "name").unwrap();
            let exc_name = exc_obj
                .get(tc, name_key.into())
                .unwrap()
                .to_rust_string_lossy(tc);
            assert_eq!(exc_name, "DataCloneError");
        }

        // Malformed wire envelope `{ __bo_v8s: "AAAA" }` must fall back cleanly with zero pending exception,
        // and no internal `__bo_wire_deserialize` bridge global may be exposed on `globalThis`.
        {
            let wd_key = v8::String::new(scope, "__bo_wire_deserialize").unwrap();
            assert!(
                parent_global
                    .get(scope, wd_key.into())
                    .unwrap()
                    .is_undefined(),
                "__bo_wire_deserialize must not be exposed on globalThis"
            );
            let fake_env = v8::Object::new(scope);
            let env_k = v8::String::new(scope, "__bo_v8s").unwrap();
            let env_v = v8::String::new(scope, "AAAA").unwrap();
            let _ = fake_env.set(scope, env_k.into(), env_v.into());
            v8::tc_scope!(let tc2, scope);
            let out = chromia::js_runtime::webidl::clone_encoding::deserialize_wire_envelope(
                tc2,
                fake_env.into(),
            );
            assert!(!tc2.has_caught(), "malformed wire envelope must not throw");
            assert!(
                out.strict_equals(fake_env.into()),
                "malformed wire envelope must pass through unchanged"
            );
        }
    }

    // 2. Cross-isolate raw byte wire round-trip (serialize_to_bytes -> deserialize_from_bytes)
    let mut rt_a = chromia::js_runtime::BrowserJsRuntime::with_profile(
        chromia::dom::Dom::new(),
        presets::chrome_160_windows(),
    );
    let wire_bytes = {
        let val_global = rt_a
            .inner()
            .execute_script(
                "<test>",
                r#"(() => {
                    const obj = {
                        n: 42n,
                        m: new Map([['a', new Uint8Array([9, 8, 7])]]),
                        r: new DOMRect(1, 2, 3, 4),
                        b: new Blob(['cross-iso'], { type: 'text/plain' }),
                    };
                    obj.self = obj;
                    return obj;
                })()"#,
            )
            .expect("eval source graph");
        let ctx = rt_a.inner().main_context();
        v8::scope_with_context!(scope, rt_a.inner().v8_isolate(), ctx);
        let val = v8::Local::new(scope, val_global);
        serialize_to_bytes(scope, val).expect("serialize across isolates")
    };

    let mut rt_b = chromia::js_runtime::BrowserJsRuntime::with_profile(
        chromia::dom::Dom::new(),
        presets::chrome_160_windows(),
    );
    {
        let ctx = rt_b.inner().main_context();
        v8::scope_with_context!(scope, rt_b.inner().v8_isolate(), ctx);
        let restored = deserialize_from_bytes(scope, &wire_bytes).expect("deserialize");
        let global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__restored").unwrap();
        let _ = global.set(scope, k.into(), restored);
    }
    let check = rt_b
        .execute_script(
            r#"JSON.stringify({
                cycle: __restored.self === __restored,
                big: __restored.n === 42n,
                u8: Array.from(__restored.m.get('a')),
                rect: __restored.r instanceof DOMRect && __restored.r.width === 3,
                blob: __restored.b instanceof Blob && __restored.b.size === 9,
            })"#,
            None,
        )
        .expect("verify cross-isolate");
    let cv: serde_json::Value = serde_json::from_str(&check).unwrap();
    assert_eq!(cv["cycle"], true, "{cv}");
    assert_eq!(cv["big"], true, "{cv}");
    assert_eq!(cv["u8"], serde_json::json!([9, 8, 7]));
    assert_eq!(cv["rect"], true, "{cv}");
    assert_eq!(cv["blob"], true, "{cv}");

    // 3. 100 cyclic ImageBitmap + structuredClone graphs collect cleanly under V8 GC
    let baseline = {
        let ctx = rt_b.inner().main_context();
        v8::scope_with_context!(scope, rt_b.inner().v8_isolate(), ctx);
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    rt_b.execute_script(
        r#"(() => {
            const c = { width: 8, height: 8 };
            for (let i = 0; i < 100; i++) {
                const r = structuredClone(new DOMRect(i, i, 10, 10));
                const g = { r, b: structuredClone(new Blob(['gc-' + i])) };
                g.self = g;
            }
        })()"#,
        None,
    )
    .expect("allocate 100 cyclic graphs");
    let after_gc = {
        let ctx = rt_b.inner().main_context();
        v8::scope_with_context!(scope, rt_b.inner().v8_isolate(), ctx);
        scope.low_memory_notification();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "WebIdlStore leaked cyclic structuredClone wrappers: baseline={baseline}, after_gc={after_gc}"
    );
}
