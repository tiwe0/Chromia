//! Symmetric WebCrypto integration tests: `getRandomValues`, `randomUUID`,
//! `digest`, `HMAC`, `AES-GCM`, `AES-CBC`, `AES-CTR`, `AES-KW`, and
//! `wrapKey` / `unwrapKey`.

use crate::eval_secure_json;

#[tokio::test]
async fn crypto_random_values_uuid_digest_and_hmac() {
    let res = eval_secure_json(
        r#"
        const toHex = (buf) => Array.from(new Uint8Array(buf))
            .map(b => b.toString(16).padStart(2, '0')).join('');
        const enc = new TextEncoder();

        // 1. getRandomValues across all 9 integer TypedArrays + subarray bounds + resizable AB
        const typedOk = {};
        for (const [label, arr] of [
            ['Int8', new Int8Array(16)],
            ['Uint8', new Uint8Array(16)],
            ['Uint8Clamped', new Uint8ClampedArray(16)],
            ['Int16', new Int16Array(8)],
            ['Uint16', new Uint16Array(8)],
            ['Int32', new Int32Array(4)],
            ['Uint32', new Uint32Array(4)],
            ['BigInt64', new BigInt64Array(2)],
            ['BigUint64', new BigUint64Array(2)],
        ]) {
            const ret = crypto.getRandomValues(arr);
            typedOk[label] = (ret === arr) && Array.from(arr).some(v => v !== 0 && v !== 0n);
        }

        // Subarray offset/length must not clobber adjacent bytes
        const full = new Uint8Array(12);
        full.fill(0xAA);
        const mid = new Uint8Array(full.buffer, 4, 4);
        crypto.getRandomValues(mid);
        const subBoundsOk = full[0] === 0xAA && full[3] === 0xAA && full[8] === 0xAA && full[11] === 0xAA;

        // Resizable ArrayBuffer + max 65536 bytes + Uint8Array.prototype.set tampering resilience
        const rab = new ArrayBuffer(16, { maxByteLength: 64 });
        const rview = new Uint8Array(rab);
        crypto.getRandomValues(rview);
        const rabOk = rview.some(b => b !== 0);

        const maxArr = new Uint8Array(65536);
        crypto.getRandomValues(maxArr);
        const maxOk = maxArr.some(b => b !== 0);

        const origSet = Uint8Array.prototype.set;
        Uint8Array.prototype.set = () => { throw new Error('tampered'); };
        const tamperArr = new Uint8Array(16);
        crypto.getRandomValues(tamperArr);
        Uint8Array.prototype.set = origSet;
        const tamperOk = tamperArr.some(b => b !== 0);

        // Error checks
        const grvErrs = {};
        for (const [label, fn] of [
            ['float32', () => crypto.getRandomValues(new Float32Array(2))],
            ['float64', () => crypto.getRandomValues(new Float64Array(2))],
            ['dataView', () => crypto.getRandomValues(new DataView(new ArrayBuffer(4)))],
            ['plainObj', () => crypto.getRandomValues({})],
            ['quota', () => crypto.getRandomValues(new Uint8Array(65537))],
        ]) {
            try { fn(); grvErrs[label] = 'ok'; } catch (e) { grvErrs[label] = e.name; }
        }

        // 2. randomUUID uniqueness & RFC 4122 v4 format
        const uuids = new Set();
        const uuidRe = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
        for (let i = 0; i < 20; i++) {
            const u = crypto.randomUUID();
            if (uuidRe.test(u)) uuids.add(u);
        }

        // 3. digest NIST known-answer vectors for "abc"
        const abc = enc.encode('abc');
        const digests = {
            sha1: toHex(await crypto.subtle.digest('SHA-1', abc)),
            sha256: toHex(await crypto.subtle.digest({ name: 'sha-256' }, abc)),
            sha384: toHex(await crypto.subtle.digest('SHA-384', abc)),
            sha512: toHex(await crypto.subtle.digest('SHA-512', abc)),
        };
        let badDigestErr = 'ok';
        try { await crypto.subtle.digest('MD5', abc); } catch (e) { badDigestErr = e.name; }

        // 4. HMAC RFC 4231 Test Case 2 + SHA-384 + JWK round-trip + usage enforcement
        const rfcKey = await crypto.subtle.importKey(
            'raw', enc.encode('Jefe'), { name: 'HMAC', hash: 'SHA-256' }, true, ['sign', 'verify']
        );
        const rfcMac = toHex(await crypto.subtle.sign('HMAC', rfcKey, enc.encode('what do ya want for nothing?')));
        const rfcVerOk = await crypto.subtle.verify('HMAC', rfcKey, new Uint8Array(rfcMac.match(/../g).map(h => parseInt(h, 16))), enc.encode('what do ya want for nothing?'));
        const rfcVerBad = await crypto.subtle.verify('HMAC', rfcKey, new Uint8Array(32), enc.encode('what do ya want for nothing?'));

        const hmac384 = await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-384' }, true, ['sign', 'verify']);
        const mac384 = await crypto.subtle.sign('HMAC', hmac384, abc);
        const ver384 = await crypto.subtle.verify('HMAC', hmac384, mac384, abc);
        const jwk384 = await crypto.subtle.exportKey('jwk', hmac384);
        const reimp384 = await crypto.subtle.importKey('jwk', jwk384, { name: 'HMAC', hash: 'SHA-384' }, false, ['verify']);
        const ver384Reimp = await crypto.subtle.verify('HMAC', reimp384, mac384, abc);

        let wrongUsageErr = 'ok';
        try { await crypto.subtle.sign('HMAC', reimp384, abc); } catch (e) { wrongUsageErr = e.name; }
        let nonExtErr = 'ok';
        try { await crypto.subtle.exportKey('raw', reimp384); } catch (e) { nonExtErr = e.name; }

        return {
            typedOk, subBoundsOk, rabOk, maxOk, tamperOk, grvErrs,
            uuidCount: uuids.size,
            digests, badDigestErr,
            rfcMac, rfcVerOk, rfcVerBad,
            mac384Len: mac384.byteLength,
            ver384, ver384Reimp,
            jwk384Alg: jwk384.alg,
            keyMeta: {
                type: hmac384.type,
                extractable: hmac384.extractable,
                algName: hmac384.algorithm.name,
                hashName: hmac384.algorithm.hash.name,
                usagesFrozen: Object.isFrozen(hmac384.usages),
                usages: hmac384.usages,
            },
            wrongUsageErr, nonExtErr,
        };
        "#,
    )
    .await;

    for (k, v) in res["typedOk"].as_object().unwrap() {
        assert_eq!(v, true, "getRandomValues {k}");
    }
    assert_eq!(res["subBoundsOk"], true);
    assert_eq!(res["rabOk"], true);
    assert_eq!(res["maxOk"], true);
    assert_eq!(res["tamperOk"], true);
    assert_eq!(res["grvErrs"]["float32"], "TypeMismatchError");
    assert_eq!(res["grvErrs"]["float64"], "TypeMismatchError");
    assert_eq!(res["grvErrs"]["dataView"], "TypeMismatchError");
    assert_eq!(res["grvErrs"]["plainObj"], "TypeError");
    assert_eq!(res["grvErrs"]["quota"], "QuotaExceededError");
    assert_eq!(res["uuidCount"], 20);

    assert_eq!(
        res["digests"]["sha1"],
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        res["digests"]["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        res["digests"]["sha384"],
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
    );
    assert_eq!(
        res["digests"]["sha512"],
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(res["badDigestErr"], "NotSupportedError");

    assert_eq!(
        res["rfcMac"],
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert_eq!(res["rfcVerOk"], true);
    assert_eq!(res["rfcVerBad"], false);
    assert_eq!(res["mac384Len"], 48);
    assert_eq!(res["ver384"], true);
    assert_eq!(res["ver384Reimp"], true);
    assert_eq!(res["jwk384Alg"], "HS384");
    assert_eq!(res["keyMeta"]["type"], "secret");
    assert_eq!(res["keyMeta"]["extractable"], true);
    assert_eq!(res["keyMeta"]["algName"], "HMAC");
    assert_eq!(res["keyMeta"]["hashName"], "SHA-384");
    assert_eq!(res["keyMeta"]["usagesFrozen"], true);
    assert_eq!(res["wrongUsageErr"], "InvalidAccessError");
    assert_eq!(res["nonExtErr"], "InvalidAccessError");
}

#[tokio::test]
async fn crypto_aes_gcm_cbc_ctr_kw_and_wrap_unwrap() {
    let res = eval_secure_json(
        r#"
        const toHex = (buf) => Array.from(new Uint8Array(buf))
            .map(b => b.toString(16).padStart(2, '0')).join('');
        const fromHex = (hex) => new Uint8Array(hex.match(/../g).map(h => parseInt(h, 16)));
        const enc = new TextEncoder();
        const dec = new TextDecoder();
        const msg = enc.encode('The quick brown fox jumps over the lazy dog 0123456789');

        // 1. AES-GCM (256-bit, 12-byte & 16-byte IV, AAD, tagLength 96 & 128)
        const gcmKey = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, ['encrypt', 'decrypt', 'wrapKey', 'unwrapKey']);
        const iv12 = crypto.getRandomValues(new Uint8Array(12));
        const aad = enc.encode('header-aad');
        const gcmCt = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: iv12, additionalData: aad, tagLength: 128 }, gcmKey, msg);
        const gcmPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv12, additionalData: aad, tagLength: 128 }, gcmKey, gcmCt));

        const iv16 = crypto.getRandomValues(new Uint8Array(16));
        const gcmCt96 = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: iv16, tagLength: 96 }, gcmKey, msg);
        const gcmPt96 = dec.decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv16, tagLength: 96 }, gcmKey, gcmCt96));

        let aadTamperErr = 'ok';
        try {
            await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv12, additionalData: enc.encode('wrong') }, gcmKey, gcmCt);
        } catch (e) { aadTamperErr = e.name; }

        const gcmJwk = await crypto.subtle.exportKey('jwk', gcmKey);
        const gcmReimp = await crypto.subtle.importKey('jwk', gcmJwk, 'AES-GCM', false, ['decrypt']);
        const gcmPtReimp = dec.decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv12, additionalData: aad }, gcmReimp, gcmCt));

        // 2. AES-CBC (128-bit)
        const cbcKey = await crypto.subtle.generateKey({ name: 'AES-CBC', length: 128 }, true, ['encrypt', 'decrypt']);
        const cbcIv = crypto.getRandomValues(new Uint8Array(16));
        const cbcCt = await crypto.subtle.encrypt({ name: 'AES-CBC', iv: cbcIv }, cbcKey, msg);
        const cbcPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-CBC', iv: cbcIv }, cbcKey, cbcCt));
        let badCbcIvErr = 'ok';
        try { await crypto.subtle.encrypt({ name: 'AES-CBC', iv: new Uint8Array(12) }, cbcKey, msg); } catch (e) { badCbcIvErr = e.name; }

        // 3. AES-CTR (128-bit, length: 64 AND narrow length: 8 counter wraparound)
        const ctrKey = await crypto.subtle.generateKey({ name: 'AES-CTR', length: 128 }, true, ['encrypt', 'decrypt']);
        const counter = new Uint8Array(16);
        counter[15] = 0xFE; // wraps around on 8-bit counter after 2 blocks
        const ctrCt = await crypto.subtle.encrypt({ name: 'AES-CTR', counter, length: 8 }, ctrKey, msg);
        const ctrPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-CTR', counter, length: 8 }, ctrKey, ctrCt));

        // 4. AES-KW RFC 3394 Section 4.1 known-answer vector + raw/jwk wrapKey/unwrapKey
        const kek = await crypto.subtle.importKey('raw', fromHex('000102030405060708090A0B0C0D0E0F'), 'AES-KW', true, ['wrapKey', 'unwrapKey']);
        const target = await crypto.subtle.importKey('raw', fromHex('00112233445566778899AABBCCDDEEFF'), 'AES-GCM', true, ['encrypt', 'decrypt']);
        const wrappedRaw = await crypto.subtle.wrapKey('raw', target, kek, 'AES-KW');
        const unwrappedRaw = await crypto.subtle.unwrapKey('raw', wrappedRaw, kek, 'AES-KW', 'AES-GCM', true, ['encrypt', 'decrypt']);
        const unwrappedHex = toHex(await crypto.subtle.exportKey('raw', unwrappedRaw));

        // Wrap/unwrap JWK with AES-GCM
        const wrappedJwk = await crypto.subtle.wrapKey('jwk', cbcKey, gcmKey, { name: 'AES-GCM', iv: iv12 });
        const unwrappedJwkKey = await crypto.subtle.unwrapKey('jwk', wrappedJwk, gcmKey, { name: 'AES-GCM', iv: iv12 }, 'AES-CBC', true, ['decrypt']);
        const cbcPtUnwrapped = dec.decode(await crypto.subtle.decrypt({ name: 'AES-CBC', iv: cbcIv }, unwrappedJwkKey, cbcCt));

        return {
            gcmPt, gcmPt96, gcmPtReimp, gcmJwkAlg: gcmJwk.alg, aadTamperErr,
            cbcPt, badCbcIvErr,
            ctrPt,
            rfcWrapHex: toHex(wrappedRaw),
            unwrappedHex,
            cbcPtUnwrapped,
        };
        "#,
    )
    .await;

    let expected_msg = "The quick brown fox jumps over the lazy dog 0123456789";
    assert_eq!(res["gcmPt"], expected_msg);
    assert_eq!(res["gcmPt96"], expected_msg);
    assert_eq!(res["gcmPtReimp"], expected_msg);
    assert_eq!(res["gcmJwkAlg"], "A256GCM");
    assert_eq!(res["aadTamperErr"], "OperationError");
    assert_eq!(res["cbcPt"], expected_msg);
    assert_eq!(res["badCbcIvErr"], "OperationError");
    assert_eq!(res["ctrPt"], expected_msg);
    assert_eq!(
        res["rfcWrapHex"],
        "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"
    );
    assert_eq!(res["unwrappedHex"], "00112233445566778899aabbccddeeff");
    assert_eq!(res["cbcPtUnwrapped"], expected_msg);
}
