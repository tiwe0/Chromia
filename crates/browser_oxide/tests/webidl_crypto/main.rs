//! Native V8 Wave 4 W3C Web Cryptography API integration tests:
//! - `Crypto` (`getRandomValues`, `randomUUID`, `subtle`, `window.crypto`/`self.crypto`)
//! - `SubtleCrypto` (all 12 async Promise-returning methods)
//! - `CryptoKey` (`type`, `extractable`, `algorithm`, `usages`)
//! - `[SecureContext]` gating in Window, Child Realms, and DedicatedWorkers

mod asymmetric_kdf_gc_tests;
mod symmetric_tests;

use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::runtime::{create_worker_runtime, BrowserRuntimeOptions};
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use deno_core::v8;
use std::time::Duration;

pub(crate) async fn eval_url_async_json(url: &str, js_async_body: &str) -> serde_json::Value {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        url,
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("page builds");
    let script = format!(
        "(async () => {{ {js_async_body} }})().then(\
            r => {{ globalThis.__res = JSON.stringify(r); }},\
            e => {{ globalThis.__res = JSON.stringify({{ __err: String(e), stack: e && e.stack }}); }}\
        );"
    );
    page.evaluate(&script).expect("evaluate script");
    page.evaluate_async("void 0", Duration::from_millis(120))
        .await
        .ok();
    let raw = page.evaluate("globalThis.__res").expect("read __res");
    let val: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid json `{raw}`: {e}"));
    if let Some(err) = val.get("__err") {
        panic!("async script rejected on {url}: {err} (raw: {raw})");
    }
    val
}

pub(crate) async fn eval_secure_json(js_async_body: &str) -> serde_json::Value {
    eval_url_async_json("https://crypto-test.example/app", js_async_body).await
}

#[tokio::test]
async fn crypto_webidl_authenticity_descriptors_secure_gating_child_realm_and_worker() {
    // 1. Secure Window (https://)
    let res = eval_secure_json(
        r#"
        const info = {};
        for (const name of ['Crypto', 'SubtleCrypto', 'CryptoKey']) {
            const C = window[name];
            const desc = Object.getOwnPropertyDescriptor(window, name);
            let newErr = 'ok';
            try { new C(); } catch (e) { newErr = e.name + ': ' + e.message; }
            info[name] = {
                type: typeof C,
                toStr: Function.prototype.toString.call(C),
                len: C.length,
                tag: C.prototype[Symbol.toStringTag],
                e: desc.enumerable,
                w: desc.writable,
                c: desc.configurable,
                newErr,
                protoKeys: Object.getOwnPropertyNames(C.prototype).sort(),
            };
        }

        const winCryptoDesc = Object.getOwnPropertyDescriptor(window, 'crypto');
        const subtleArities = {};
        for (const m of [
            'decrypt', 'deriveBits', 'deriveKey', 'digest', 'encrypt', 'exportKey',
            'generateKey', 'importKey', 'sign', 'unwrapKey', 'verify', 'wrapKey',
        ]) {
            subtleArities[m] = SubtleCrypto.prototype[m].length;
        }

        // Illegal invocation: sync TypeError on Crypto.prototype, async rejected Promise on SubtleCrypto.prototype
        let cryptoBadThis = 'ok';
        try { Crypto.prototype.getRandomValues.call({}, new Uint8Array(1)); } catch (e) { cryptoBadThis = e.name; }

        let subtleBadThis = 'sync-ok';
        try {
            const p = SubtleCrypto.prototype.digest.call({}, 'SHA-256', new Uint8Array(1));
            if (p && typeof p.then === 'function') {
                try { await p; subtleBadThis = 'resolved'; } catch (e) { subtleBadThis = 'async-' + e.name; }
            }
        } catch (e) {
            subtleBadThis = 'sync-' + e.name;
        }

        return {
            info,
            winCrypto: {
                e: winCryptoDesc.enumerable,
                c: winCryptoDesc.configurable,
                hasGet: typeof winCryptoDesc.get === 'function',
                getName: winCryptoDesc.get && winCryptoDesc.get.name,
                setUndef: winCryptoDesc.set === undefined,
                sameObj: window.crypto === crypto,
                isCrypto: crypto instanceof Crypto,
                ownKeysLen: Object.getOwnPropertyNames(crypto).length,
                subtleSameObj: crypto.subtle === crypto.subtle,
                isSubtle: crypto.subtle instanceof SubtleCrypto,
            },
            subtleArities,
            cryptoBadThis,
            subtleBadThis,
            hookLeaked: '__bo_crypto_set_secure' in globalThis,
        };
        "#,
    )
    .await;

    for name in ["Crypto", "SubtleCrypto", "CryptoKey"] {
        let e = &res["info"][name];
        assert_eq!(e["type"], "function", "{name}");
        assert_eq!(e["toStr"], format!("function {name}() {{ [native code] }}"));
        assert_eq!(e["len"], 0);
        assert_eq!(e["tag"], name);
        assert_eq!(e["e"], false);
        assert_eq!(e["w"], true);
        assert_eq!(e["c"], true);
        assert!(
            e["newErr"]
                .as_str()
                .unwrap()
                .contains("Illegal constructor"),
            "{name} newErr={}",
            e["newErr"]
        );
    }
    assert_eq!(
        res["info"]["Crypto"]["protoKeys"],
        serde_json::json!(["constructor", "getRandomValues", "randomUUID", "subtle"])
    );
    assert_eq!(
        res["info"]["CryptoKey"]["protoKeys"],
        serde_json::json!(["algorithm", "constructor", "extractable", "type", "usages"])
    );
    assert_eq!(res["winCrypto"]["e"], true);
    assert_eq!(res["winCrypto"]["c"], true);
    assert_eq!(res["winCrypto"]["hasGet"], true);
    assert_eq!(res["winCrypto"]["getName"], "get crypto");
    assert_eq!(res["winCrypto"]["setUndef"], true);
    assert_eq!(res["winCrypto"]["sameObj"], true);
    assert_eq!(res["winCrypto"]["isCrypto"], true);
    assert_eq!(res["winCrypto"]["ownKeysLen"], 0);
    assert_eq!(res["winCrypto"]["subtleSameObj"], true);
    assert_eq!(res["winCrypto"]["isSubtle"], true);
    assert_eq!(
        res["subtleArities"],
        serde_json::json!({
            "decrypt": 3, "deriveBits": 2, "deriveKey": 5, "digest": 2,
            "encrypt": 3, "exportKey": 2, "generateKey": 3, "importKey": 5,
            "sign": 3, "unwrapKey": 7, "verify": 4, "wrapKey": 4,
        })
    );
    assert_eq!(res["cryptoBadThis"], "TypeError");
    assert_eq!(res["subtleBadThis"], "async-TypeError");
    assert_eq!(res["hookLeaked"], false);

    // 2. Insecure Window (http:// & data:): exact Chrome 148 `[SecureContext]` shape
    for insecure_url in ["http://insecure.example/page", "data:text/html,hi"] {
        let insec = eval_url_async_json(
            insecure_url,
            r#"
            const buf = new Uint8Array(8);
            crypto.getRandomValues(buf);
            return {
                isSecure: self.isSecureContext,
                hasCryptoCtor: typeof Crypto === 'function',
                isCrypto: crypto instanceof Crypto,
                cryptoOwnLen: Object.getOwnPropertyNames(crypto).length,
                protoKeys: Object.getOwnPropertyNames(Crypto.prototype).sort(),
                subtleUndef: typeof SubtleCrypto === 'undefined' && crypto.subtle === undefined,
                keyUndef: typeof CryptoKey === 'undefined',
                uuidUndef: crypto.randomUUID === undefined,
                nonZero: buf.some(b => b !== 0),
                hookLeaked: '__bo_crypto_set_secure' in globalThis,
            };
            "#,
        )
        .await;
        assert_eq!(insec["isSecure"], false, "{insecure_url}");
        assert_eq!(insec["hasCryptoCtor"], true, "{insecure_url}");
        assert_eq!(insec["isCrypto"], true, "{insecure_url}");
        assert_eq!(insec["cryptoOwnLen"], 0, "{insecure_url}");
        assert_eq!(
            insec["protoKeys"],
            serde_json::json!(["constructor", "getRandomValues"]),
            "{insecure_url}"
        );
        assert_eq!(insec["subtleUndef"], true, "{insecure_url}");
        assert_eq!(insec["keyUndef"], true, "{insecure_url}");
        assert_eq!(insec["uuidUndef"], true, "{insecure_url}");
        assert_eq!(insec["nonZero"], true, "{insecure_url}");
        assert_eq!(insec["hookLeaked"], false, "{insecure_url}");
    }

    // 3. Child realm distinctness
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
        let main_global = scope.get_current_context().global(scope);
        let (child_ctx_g, _) = create_child_realm(scope).expect("create_child_realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = child_ctx.global(scope);
        for name in ["Crypto", "SubtleCrypto", "CryptoKey"] {
            let k = v8::String::new(scope, name).unwrap();
            let mv = main_global.get(scope, k.into()).unwrap();
            let cv = child_global.get(scope, k.into()).unwrap();
            assert!(mv.is_function(), "main {name}");
            assert!(cv.is_function(), "child {name}");
            assert!(!mv.strict_equals(cv), "{name} must be realm-distinct");
        }
    }

    // 4. DedicatedWorker exposure (secure vs insecure)
    let mut sec_worker = create_worker_runtime(Some(presets::chrome_160_macos()), true);
    let sec_val = sec_worker
        .execute_script(
            "<worker-crypto-sec>",
            r#"JSON.stringify({
                c: typeof Crypto,
                s: typeof SubtleCrypto,
                k: typeof CryptoKey,
                inst: self.crypto instanceof Crypto,
                sub: self.crypto.subtle instanceof SubtleCrypto,
                uuid: /^[0-9a-f-]{36}$/.test(self.crypto.randomUUID()),
                hook: '__bo_crypto_set_secure' in globalThis,
            })"#,
        )
        .expect("secure worker eval");
    let sec_json: serde_json::Value = {
        let ctx = sec_worker.main_context();
        v8::scope_with_context!(scope, sec_worker.v8_isolate(), &ctx);
        serde_json::from_str(&v8::Local::new(scope, sec_val).to_rust_string_lossy(scope)).unwrap()
    };
    assert_eq!(sec_json["c"], "function");
    assert_eq!(sec_json["s"], "function");
    assert_eq!(sec_json["k"], "function");
    assert_eq!(sec_json["inst"], true);
    assert_eq!(sec_json["sub"], true);
    assert_eq!(sec_json["uuid"], true);
    assert_eq!(sec_json["hook"], false);

    let mut insec_worker = create_worker_runtime(Some(presets::chrome_160_macos()), false);
    let insec_val = insec_worker
        .execute_script(
            "<worker-crypto-insec>",
            r#"JSON.stringify({
                c: typeof Crypto,
                s: typeof SubtleCrypto,
                k: typeof CryptoKey,
                protoKeys: Object.getOwnPropertyNames(Crypto.prototype).sort(),
                sub: typeof self.crypto.subtle,
                uuid: typeof self.crypto.randomUUID,
                hook: '__bo_crypto_set_secure' in globalThis,
            })"#,
        )
        .expect("insecure worker eval");
    let insec_json: serde_json::Value = {
        let ctx = insec_worker.main_context();
        v8::scope_with_context!(scope, insec_worker.v8_isolate(), &ctx);
        serde_json::from_str(&v8::Local::new(scope, insec_val).to_rust_string_lossy(scope)).unwrap()
    };
    assert_eq!(insec_json["c"], "function");
    assert_eq!(insec_json["s"], "undefined");
    assert_eq!(insec_json["k"], "undefined");
    assert_eq!(
        insec_json["protoKeys"],
        serde_json::json!(["constructor", "getRandomValues"])
    );
    assert_eq!(insec_json["sub"], "undefined");
    assert_eq!(insec_json["uuid"], "undefined");
    assert_eq!(insec_json["hook"], false);
}
