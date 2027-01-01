//! Asymmetric (`ECDSA`, `ECDH`, `Ed25519`, `RSASSA-PKCS1-v1_5`, `RSA-PSS`,
//! `RSA-OAEP`), KDF (`PBKDF2`, `HKDF`), warm-reuse `[SecureContext]` restore,
//! and cyclic GC reclamation tests for Wave 4 WebCrypto.

use crate::eval_secure_json;
use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::webidl::crypto::apply_secure_context;
use chromia::js_runtime::webidl::reset_for_reuse;
use chromia::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

#[tokio::test]
async fn crypto_ecdsa_ecdh_ed25519_rsa_pbkdf2_and_hkdf() {
    let res = eval_secure_json(
        r#"
        const toHex = (buf) => Array.from(new Uint8Array(buf))
            .map(b => b.toString(16).padStart(2, '0')).join('');
        const fromHex = (hex) => new Uint8Array(hex.match(/../g).map(h => parseInt(h, 16)));
        const enc = new TextEncoder();
        const dec = new TextDecoder();
        const msg = enc.encode('asymmetric-webcrypto-payload');

        // 1. ECDSA (P-256 + P-384): IEEE P1363 raw r||s, spki/pkcs8/raw/jwk round-trip
        const ec256 = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
        const ecSig = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, ec256.privateKey, msg);
        const ecVer = await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, ec256.publicKey, ecSig, msg);
        const ecVerBad = await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, ec256.publicKey, ecSig, enc.encode('tampered'));

        const ecRawPub = await crypto.subtle.exportKey('raw', ec256.publicKey);
        const ecSpki = await crypto.subtle.exportKey('spki', ec256.publicKey);
        const ecPkcs8 = await crypto.subtle.exportKey('pkcs8', ec256.privateKey);
        const ecPrivJwk = await crypto.subtle.exportKey('jwk', ec256.privateKey);
        const ecPubFromRaw = await crypto.subtle.importKey('raw', ecRawPub, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
        const ecPubFromSpki = await crypto.subtle.importKey('spki', ecSpki, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
        const ecPrivFromJwk = await crypto.subtle.importKey('jwk', ecPrivJwk, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']);
        const ecSig2 = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, ecPrivFromJwk, msg);
        const ecRoundTrip = (await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, ecPubFromRaw, ecSig2, msg))
            && (await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, ecPubFromSpki, ecSig, msg));
        const ecPrivFromPkcs8 = await crypto.subtle.importKey('pkcs8', ecPkcs8, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
        const ecSig3 = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, ecPrivFromPkcs8, msg);
        const ecPkcs8Ok = await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, ec256.publicKey, ecSig3, msg);

        // 2. ECDH (P-384) key agreement + deriveKey(AES-GCM)
        const alice = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-384' }, true, ['deriveBits', 'deriveKey']);
        const bob = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-384' }, true, ['deriveBits', 'deriveKey']);
        const bitsA = toHex(await crypto.subtle.deriveBits({ name: 'ECDH', public: bob.publicKey }, alice.privateKey, 384));
        const bitsB = toHex(await crypto.subtle.deriveBits({ name: 'ECDH', public: alice.publicKey }, bob.privateKey, 384));
        const aesA = await crypto.subtle.deriveKey({ name: 'ECDH', public: bob.publicKey }, alice.privateKey, { name: 'AES-GCM', length: 256 }, true, ['encrypt']);
        const aesB = await crypto.subtle.deriveKey({ name: 'ECDH', public: alice.publicKey }, bob.privateKey, { name: 'AES-GCM', length: 256 }, true, ['decrypt']);
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const ecdhCt = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, aesA, msg);
        const ecdhPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, aesB, ecdhCt));

        // 3. Ed25519: sign/verify + raw/spki/pkcs8/jwk
        const ed = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
        const edSig = await crypto.subtle.sign('Ed25519', ed.privateKey, msg);
        const edVer = await crypto.subtle.verify('Ed25519', ed.publicKey, edSig, msg);
        const edRaw = await crypto.subtle.exportKey('raw', ed.publicKey);
        const edSpki = await crypto.subtle.exportKey('spki', ed.publicKey);
        const edPkcs8 = await crypto.subtle.exportKey('pkcs8', ed.privateKey);
        const edJwk = await crypto.subtle.exportKey('jwk', ed.privateKey);
        const edPubRaw = await crypto.subtle.importKey('raw', edRaw, 'Ed25519', true, ['verify']);
        const edPubSpki = await crypto.subtle.importKey('spki', edSpki, 'Ed25519', true, ['verify']);
        const edPrivJwk = await crypto.subtle.importKey('jwk', edJwk, 'Ed25519', true, ['sign']);
        const edPrivP8 = await crypto.subtle.importKey('pkcs8', edPkcs8, 'Ed25519', false, ['sign']);
        const edSig2 = await crypto.subtle.sign('Ed25519', edPrivJwk, msg);
        const edSig3 = await crypto.subtle.sign('Ed25519', edPrivP8, msg);
        const edRoundTrip = (await crypto.subtle.verify('Ed25519', edPubRaw, edSig2, msg))
            && (await crypto.subtle.verify('Ed25519', edPubSpki, edSig3, msg));

        // 4. RSA: RSASSA-PKCS1-v1_5, RSA-PSS, RSA-OAEP (with custom label + JWK/SPKI/PKCS8)
        const rsaParams = (name, hash) => ({ name, modulusLength: 1024, publicExponent: new Uint8Array([1, 0, 1]), hash });
        const pkcs1 = await crypto.subtle.generateKey(rsaParams('RSASSA-PKCS1-v1_5', 'SHA-256'), true, ['sign', 'verify']);
        const p1Sig = await crypto.subtle.sign('RSASSA-PKCS1-v1_5', pkcs1.privateKey, msg);
        const p1Ver = await crypto.subtle.verify('RSASSA-PKCS1-v1_5', pkcs1.publicKey, p1Sig, msg);

        const pss = await crypto.subtle.generateKey(rsaParams('RSA-PSS', 'SHA-256'), true, ['sign', 'verify']);
        const pssSig = await crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 32 }, pss.privateKey, msg);
        const pssVer = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 32 }, pss.publicKey, pssSig, msg);
        const pssJwk = await crypto.subtle.exportKey('jwk', pss.privateKey);
        const pssReimp = await crypto.subtle.importKey('jwk', pssJwk, { name: 'RSA-PSS', hash: 'SHA-256' }, false, ['sign']);
        const pssSig2 = await crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 32 }, pssReimp, msg);
        const pssRoundTrip = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 32 }, pss.publicKey, pssSig2, msg);

        const oaep = await crypto.subtle.generateKey(rsaParams('RSA-OAEP', 'SHA-256'), true, ['encrypt', 'decrypt', 'wrapKey', 'unwrapKey']);
        const label = enc.encode('oaep-label');
        const oaepCt = await crypto.subtle.encrypt({ name: 'RSA-OAEP', label }, oaep.publicKey, msg);
        const oaepPt = dec.decode(await crypto.subtle.decrypt({ name: 'RSA-OAEP', label }, oaep.privateKey, oaepCt));
        let oaepBadLabelErr = 'ok';
        try { await crypto.subtle.decrypt({ name: 'RSA-OAEP', label: enc.encode('bad') }, oaep.privateKey, oaepCt); } catch (e) { oaepBadLabelErr = e.name; }
        const oaepSpki = await crypto.subtle.exportKey('spki', oaep.publicKey);
        const oaepPkcs8 = await crypto.subtle.exportKey('pkcs8', oaep.privateKey);
        const oaepPub2 = await crypto.subtle.importKey('spki', oaepSpki, { name: 'RSA-OAEP', hash: 'SHA-256' }, true, ['encrypt']);
        const oaepPriv2 = await crypto.subtle.importKey('pkcs8', oaepPkcs8, { name: 'RSA-OAEP', hash: 'SHA-256' }, false, ['decrypt']);
        const oaepCt2 = await crypto.subtle.encrypt({ name: 'RSA-OAEP' }, oaepPub2, msg);
        const oaepPt2 = dec.decode(await crypto.subtle.decrypt({ name: 'RSA-OAEP' }, oaepPriv2, oaepCt2));

        // 5. PBKDF2 (RFC 6070 vector + extractable rejection)
        let pbkdfExtErr = 'ok';
        try { await crypto.subtle.importKey('raw', enc.encode('pw'), 'PBKDF2', true, ['deriveBits']); } catch (e) { pbkdfExtErr = e.name; }
        const pbKey = await crypto.subtle.importKey('raw', enc.encode('password'), 'PBKDF2', false, ['deriveBits', 'deriveKey']);
        const pbBits = toHex(await crypto.subtle.deriveBits({ name: 'PBKDF2', salt: enc.encode('salt'), iterations: 1, hash: 'SHA-1' }, pbKey, 160));
        const pbAes = await crypto.subtle.deriveKey({ name: 'PBKDF2', salt: enc.encode('salt'), iterations: 10, hash: 'SHA-256' }, pbKey, { name: 'AES-GCM', length: 256 }, true, ['encrypt']);

        // 6. HKDF (RFC 5869 Test Case 1 exact SHA-256 vector)
        const hkdfIkm = fromHex('0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b');
        const hkdfSalt = fromHex('000102030405060708090a0b0c');
        const hkdfInfo = fromHex('f0f1f2f3f4f5f6f7f8f9');
        const hkKey = await crypto.subtle.importKey('raw', hkdfIkm, 'HKDF', false, ['deriveBits', 'deriveKey']);
        const hkBits = toHex(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: hkdfSalt, info: hkdfInfo }, hkKey, 42 * 8));

        return {
            ecSigLen: ecSig.byteLength, ecVer, ecVerBad, ecRoundTrip, ecPkcs8Ok,
            ecdhEqual: bitsA === bitsB && bitsA.length === 96,
            ecdhPt,
            edSigLen: edSig.byteLength, edVer, edRoundTrip, edKty: edJwk.kty, edCrv: edJwk.crv,
            p1Ver, pssVer, pssRoundTrip,
            oaepPt, oaepPt2, oaepBadLabelErr,
            pbkdfExtErr, pbBits, pbAesLen: pbAes.algorithm.length,
            hkBits,
        };
        "#,
    )
    .await;

    assert_eq!(res["ecSigLen"], 64);
    assert_eq!(res["ecVer"], true);
    assert_eq!(res["ecVerBad"], false);
    assert_eq!(res["ecRoundTrip"], true);
    assert_eq!(res["ecPkcs8Ok"], true);
    assert_eq!(res["ecdhEqual"], true);
    assert_eq!(res["ecdhPt"], "asymmetric-webcrypto-payload");
    assert_eq!(res["edSigLen"], 64);
    assert_eq!(res["edVer"], true);
    assert_eq!(res["edRoundTrip"], true);
    assert_eq!(res["edKty"], "OKP");
    assert_eq!(res["edCrv"], "Ed25519");
    assert_eq!(res["p1Ver"], true);
    assert_eq!(res["pssVer"], true);
    assert_eq!(res["pssRoundTrip"], true);
    assert_eq!(res["oaepPt"], "asymmetric-webcrypto-payload");
    assert_eq!(res["oaepPt2"], "asymmetric-webcrypto-payload");
    assert_eq!(res["oaepBadLabelErr"], "OperationError");
    assert_eq!(res["pbkdfExtErr"], "SyntaxError");
    assert_eq!(res["pbBits"], "0c60c80f961f0e71f3a9b524af6012062fe037a6");
    assert_eq!(res["pbAesLen"], 256);
    assert_eq!(
        res["hkBits"],
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
    );
}

#[tokio::test]
async fn crypto_warm_reuse_secure_transitions_and_cyclic_gc() {
    // 1. Warm reuse restores `[SecureContext]` & canonical `window.crypto` getter
    //    even after an insecure transition or user-script shadowing/deletion.
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            is_secure_context: true,
            ..Default::default()
        },
    );
    {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        apply_secure_context(scope, false);
    }
    let after_insec = rt
        .execute_script(
            r#"JSON.stringify({
                s: typeof SubtleCrypto,
                k: typeof CryptoKey,
                keys: Object.getOwnPropertyNames(Crypto.prototype).sort(),
            })"#,
            None,
        )
        .expect("check insecure");
    let v_insec: serde_json::Value = serde_json::from_str(&after_insec).unwrap();
    assert_eq!(v_insec["s"], "undefined");
    assert_eq!(v_insec["k"], "undefined");
    assert_eq!(
        v_insec["keys"],
        serde_json::json!(["constructor", "getRandomValues"])
    );

    // Shadow/delete window.crypto, then run `reset_for_reuse(scope)` on a secure page
    rt.execute_script("delete window.crypto;", None)
        .expect("delete window.crypto");
    {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        reset_for_reuse(scope);
    }
    let after_restore = rt
        .execute_script(
            r#"JSON.stringify({
                s: typeof SubtleCrypto,
                k: typeof CryptoKey,
                c: crypto instanceof Crypto,
                sub: crypto.subtle instanceof SubtleCrypto,
                keys: Object.getOwnPropertyNames(Crypto.prototype).sort(),
            })"#,
            None,
        )
        .expect("check restored");
    let v_rest: serde_json::Value = serde_json::from_str(&after_restore).unwrap();
    assert_eq!(v_rest["s"], "function");
    assert_eq!(v_rest["k"], "function");
    assert_eq!(v_rest["c"], true);
    assert_eq!(v_rest["sub"], true);
    assert_eq!(
        v_rest["keys"],
        serde_json::json!(["constructor", "getRandomValues", "randomUUID", "subtle"])
    );

    // 2. Full-GC reclamation of 60 cyclic `CryptoKey` graphs (zero `v8::Global` leaks)
    let baseline = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    rt.execute_script(
        r#"
        (async () => {
            for (let i = 0; i < 60; i++) {
                const k = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt', 'decrypt']);
                const alg = k.algorithm;
                const usg = k.usages;
                // Deliberate JS reference cycles back into CryptoKey + cached algorithm/usages
                k.__cyc = { k, alg, usg };
                alg.__back = k;
            }
        })();
        "#,
        None,
    )
    .expect("allocate 60 cyclic CryptoKey graphs");

    let after_gc = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        for _ in 0..4 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "cyclic CryptoKey graphs leaked native WebIdlStore slots: baseline={baseline}, after_gc={after_gc}"
    );
}

#[tokio::test]
async fn round1_security_and_spec_regressions() {
    let res = eval_secure_json(
        r#"
        const enc = new TextEncoder();
        const msg = enc.encode('round1-security-regression-payload');
        const errName = async (fn) => {
            try { await fn(); return 'OK'; } catch (e) { return e.name; }
        };

        // #1 [P0 SECURITY] RSA-PSS saltLength sign-wrap / BoringSSL negative sentinels (-2 AUTO / -1 DIGEST / -3 MAX)
        const pss = await crypto.subtle.generateKey(
            { name: 'RSA-PSS', modulusLength: 1024, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' },
            true,
            ['sign', 'verify']
        );
        // For 1024-bit RSA + SHA-256: emLen = ceil(1023/8) = 128, maxSalt = 128 - 32 - 2 = 94
        const maxSalt = 94;
        const sig32 = await crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 32 }, pss.privateKey, msg);
        const sig0 = await crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 0 }, pss.privateKey, msg);
        const sigMax = await crypto.subtle.sign({ name: 'RSA-PSS', saltLength: maxSalt }, pss.privateKey, msg);

        const pssVerifyValid0 = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 0 }, pss.publicKey, sig0, msg);
        const pssVerifyValidMax = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: maxSalt }, pss.publicKey, sigMax, msg);
        // Must return false (NOT true via BoringSSL -2 AUTO / -1 DIGEST / -3 MAX)!
        const pssVerifyWrapAuto = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 0xFFFFFFFE }, pss.publicKey, sig32, msg);
        const pssVerifyWrapDigest = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 0xFFFFFFFF }, pss.publicKey, sig32, msg);
        const pssVerifyWrapMax = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: 0xFFFFFFFD }, pss.publicKey, sigMax, msg);
        const pssVerifyOverMax = await crypto.subtle.verify({ name: 'RSA-PSS', saltLength: maxSalt + 1 }, pss.publicKey, sig32, msg);
        const pssVerifyNeg = await errName(() => crypto.subtle.verify({ name: 'RSA-PSS', saltLength: -2 }, pss.publicKey, sig32, msg));

        const pssSignWrapAuto = await errName(() => crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 0xFFFFFFFE }, pss.privateKey, msg));
        const pssSignWrapDigest = await errName(() => crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 0xFFFFFFFF }, pss.privateKey, msg));
        const pssSignWrapMax = await errName(() => crypto.subtle.sign({ name: 'RSA-PSS', saltLength: 0xFFFFFFFD }, pss.privateKey, msg));
        const pssSignOverMax = await errName(() => crypto.subtle.sign({ name: 'RSA-PSS', saltLength: maxSalt + 1 }, pss.privateKey, msg));
        const pssSignNeg = await errName(() => crypto.subtle.sign({ name: 'RSA-PSS', saltLength: -2 }, pss.privateKey, msg));

        // #2 [P1 SECURITY/DoS] [EnforceRange] on deriveBits/PBKDF2/HMAC + 1 MiB cap
        const pbKey = await crypto.subtle.importKey('raw', enc.encode('pw'), 'PBKDF2', false, ['deriveBits', 'deriveKey']);
        const pbParams = { name: 'PBKDF2', salt: enc.encode('salt'), iterations: 1, hash: 'SHA-256' };
        const deriveNeg = await errName(() => crypto.subtle.deriveBits(pbParams, pbKey, -8));
        const deriveNaN = await errName(() => crypto.subtle.deriveBits(pbParams, pbKey, NaN));
        const deriveInf = await errName(() => crypto.subtle.deriveBits(pbParams, pbKey, Infinity));
        const deriveOverU32 = await errName(() => crypto.subtle.deriveBits(pbParams, pbKey, 0x100000000));
        const deriveOverCap = await errName(() => crypto.subtle.deriveBits(pbParams, pbKey, 16 * 1024 * 1024));
        const pbkdfNegIter = await errName(() => crypto.subtle.deriveBits({ name: 'PBKDF2', salt: enc.encode('s'), iterations: -1, hash: 'SHA-256' }, pbKey, 128));
        const hmacGenHuge = await errName(() => crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256', length: 0xFFFFFFFF }, true, ['sign']));
        const hmacGenOverCap = await errName(() => crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256', length: 16 * 1024 * 1024 }, true, ['sign']));
        const hmacGenNeg = await errName(() => crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256', length: -1 }, true, ['sign']));
        const hmacDeriveOverCap = await errName(() => crypto.subtle.deriveKey(pbParams, pbKey, { name: 'HMAC', hash: 'SHA-256', length: 16 * 1024 * 1024 }, true, ['sign']));

        // #3a [P2 SPEC] ECDSA public key importKey with empty keyUsages [] across raw/spki/jwk
        const ec = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
        const ecRaw = await crypto.subtle.exportKey('raw', ec.publicKey);
        const ecSpki = await crypto.subtle.exportKey('spki', ec.publicKey);
        const ecPubJwk = await crypto.subtle.exportKey('jwk', ec.publicKey);
        const ecImpRaw = await crypto.subtle.importKey('raw', ecRaw, { name: 'ECDSA', namedCurve: 'P-256' }, true, []);
        const ecImpSpki = await crypto.subtle.importKey('spki', ecSpki, { name: 'ECDSA', namedCurve: 'P-256' }, true, []);
        const ecImpJwk = await crypto.subtle.importKey('jwk', ecPubJwk, { name: 'ECDSA', namedCurve: 'P-256' }, true, []);
        const ecdsaEmptyUsagesOk =
            ecImpRaw.type === 'public' && ecImpRaw.usages.length === 0 &&
            ecImpSpki.type === 'public' && ecImpSpki.usages.length === 0 &&
            ecImpJwk.type === 'public' && ecImpJwk.usages.length === 0;

        // #3b [P2 SPEC] JWK alg & use validation
        const aesGcm = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt', 'decrypt']);
        const aesJwk = await crypto.subtle.exportKey('jwk', aesGcm);
        const aesAlgMismatch = await errName(() => crypto.subtle.importKey('jwk', aesJwk, { name: 'AES-CBC' }, true, ['encrypt']));
        const aesUseMismatch = await errName(() => crypto.subtle.importKey('jwk', { ...aesJwk, use: 'sig' }, { name: 'AES-GCM' }, true, ['encrypt']));
        const aesUseValid = await errName(() => crypto.subtle.importKey('jwk', { ...aesJwk, use: 'enc' }, { name: 'AES-GCM' }, true, ['encrypt']));

        const hmacKey = await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign', 'verify']);
        const hmacJwk = await crypto.subtle.exportKey('jwk', hmacKey);
        const hmacAlgMismatch = await errName(() => crypto.subtle.importKey('jwk', hmacJwk, { name: 'HMAC', hash: 'SHA-512' }, true, ['sign']));
        const hmacUseMismatch = await errName(() => crypto.subtle.importKey('jwk', { ...hmacJwk, use: 'enc' }, { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']));

        const pssPubJwk = await crypto.subtle.exportKey('jwk', pss.publicKey);
        const rsaAlgMismatch = await errName(() => crypto.subtle.importKey('jwk', pssPubJwk, { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' }, true, ['verify']));
        const rsaUseMismatch = await errName(() => crypto.subtle.importKey('jwk', { ...pssPubJwk, use: 'enc' }, { name: 'RSA-PSS', hash: 'SHA-256' }, true, ['verify']));

        const ecAlgMismatch = await errName(() => crypto.subtle.importKey('jwk', { ...ecPubJwk, alg: 'ES384' }, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']));
        const ecAlgValid = await errName(() => crypto.subtle.importKey('jwk', { ...ecPubJwk, alg: 'ES256', use: 'sig' }, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']));
        const ecUseMismatch = await errName(() => crypto.subtle.importKey('jwk', { ...ecPubJwk, use: 'enc' }, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']));

        return {
            pssVerifyValid0, pssVerifyValidMax,
            pssVerifyWrapAuto, pssVerifyWrapDigest, pssVerifyWrapMax, pssVerifyOverMax, pssVerifyNeg,
            pssSignWrapAuto, pssSignWrapDigest, pssSignWrapMax, pssSignOverMax, pssSignNeg,
            deriveNeg, deriveNaN, deriveInf, deriveOverU32, deriveOverCap, pbkdfNegIter,
            hmacGenHuge, hmacGenOverCap, hmacGenNeg, hmacDeriveOverCap,
            ecdsaEmptyUsagesOk,
            aesAlgMismatch, aesUseMismatch, aesUseValid,
            hmacAlgMismatch, hmacUseMismatch,
            rsaAlgMismatch, rsaUseMismatch,
            ecAlgMismatch, ecAlgValid, ecUseMismatch,
        };
        "#,
    )
    .await;

    assert_eq!(res["pssVerifyValid0"], true);
    assert_eq!(res["pssVerifyValidMax"], true);
    assert_eq!(res["pssVerifyWrapAuto"], false);
    assert_eq!(res["pssVerifyWrapDigest"], false);
    assert_eq!(res["pssVerifyWrapMax"], false);
    assert_eq!(res["pssVerifyOverMax"], false);
    assert_eq!(res["pssVerifyNeg"], "TypeError");
    assert_eq!(res["pssSignWrapAuto"], "OperationError");
    assert_eq!(res["pssSignWrapDigest"], "OperationError");
    assert_eq!(res["pssSignWrapMax"], "OperationError");
    assert_eq!(res["pssSignOverMax"], "OperationError");
    assert_eq!(res["pssSignNeg"], "TypeError");

    assert_eq!(res["deriveNeg"], "TypeError");
    assert_eq!(res["deriveNaN"], "TypeError");
    assert_eq!(res["deriveInf"], "TypeError");
    assert_eq!(res["deriveOverU32"], "TypeError");
    assert_eq!(res["deriveOverCap"], "OperationError");
    assert_eq!(res["pbkdfNegIter"], "TypeError");
    assert_eq!(res["hmacGenHuge"], "OperationError");
    assert_eq!(res["hmacGenOverCap"], "OperationError");
    assert_eq!(res["hmacGenNeg"], "TypeError");
    assert_eq!(res["hmacDeriveOverCap"], "OperationError");

    assert_eq!(res["ecdsaEmptyUsagesOk"], true);
    assert_eq!(res["aesAlgMismatch"], "DataError");
    assert_eq!(res["aesUseMismatch"], "DataError");
    assert_eq!(res["aesUseValid"], "OK");
    assert_eq!(res["hmacAlgMismatch"], "DataError");
    assert_eq!(res["hmacUseMismatch"], "DataError");
    assert_eq!(res["rsaAlgMismatch"], "DataError");
    assert_eq!(res["rsaUseMismatch"], "DataError");
    assert_eq!(res["ecAlgMismatch"], "DataError");
    assert_eq!(res["ecAlgValid"], "OK");
    assert_eq!(res["ecUseMismatch"], "DataError");
}
