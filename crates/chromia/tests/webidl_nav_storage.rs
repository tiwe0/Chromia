//! Integration tests for Wave 2 native V8 WebIDL Navigation & Storage
//! interfaces (`Storage`, `StorageEvent`, `History`, `Location`):
//! - Chrome-matching descriptors, `[LegacyUnforgeable]` `Location` own members,
//!   `[native code]` `toString`, and receiver brand checks (`Illegal invocation`)
//! - Direct `OpState` (`DomState` & `NavSignal`) backing after `Deno` cleanup
//! - Named + indexed property interceptors & 5 MiB `QuotaExceededError` on `Storage`
//! - `History` structured state isolation, silent same-origin URL sync,
//!   cross-origin `SecurityError`, and warm-reuse reset (`__resetDomRegistries` & `reset_for_reuse`)
//! - `Location` special-scheme handling, `__pendingNavigation` / `NavSignal` signaling
//! - Worker scope isolation (`History`/`Location`/`Storage`/`StorageEvent` absent)
//! - Cyclic JS reference GC reclamation (zero `v8::Global` leaks)

use chromia::Page;
use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::{BrowserRuntimeOptions, create_worker_runtime};
use chromia::stealth::presets;
use deno_core::v8;
use serde_json::Value;

fn assert_illegal_ctor_and_brand(v: &Value) {
    assert!(
        v["ctorErr"]
            .as_str()
            .unwrap()
            .contains("Illegal constructor")
    );
    assert!(
        v["brandErr"]
            .as_str()
            .unwrap()
            .contains("Illegal invocation")
    );
}

async fn page_at(url: &str) -> Page {
    Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        url,
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

fn eval_json(page: &mut Page, expr: &str) -> Value {
    let raw = page
        .evaluate(expr)
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}

/// Like [`eval_json`] for a script that returns a promise.
async fn eval_json_later(page: &mut Page, expr: &str) -> Value {
    let raw = page
        .evaluate_with_options(expr, true, std::time::Duration::from_secs(5))
        .await
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}

fn assert_pending_nav(page: &mut Page, expected_url: &str, expected_kind: &str) {
    let nav = page
        .event_loop()
        .runtime_mut()
        .take_pending_navigation()
        .expect("expected pending navigation in Rust OpState");
    assert_eq!(
        (nav.url.as_str(), nav.kind.as_str()),
        (expected_url, expected_kind)
    );
}

#[tokio::test]
async fn storage_native_descriptors_interceptors_and_quota() {
    let mut page = page_at("https://shop.example/cart").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            const winLsDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');
            const winSsDesc = Object.getOwnPropertyDescriptor(window, 'sessionStorage');
            let ctorErr = '';
            try { new Storage(); } catch (e) { ctorErr = e.name + ': ' + e.message; }
            let brandErr = '';
            try { Storage.prototype.getItem.call({}); } catch (e) { brandErr = e.name + ': ' + e.message; }

            localStorage.clear();
            sessionStorage.clear();

            // Named property + method interop
            localStorage.setItem('alpha', '1');
            localStorage.beta = '2';
            Object.defineProperty(localStorage, 'gamma', { value: 3 });

            // Indexed property interop (must not duplicate in Object.keys)
            localStorage[0] = 'zero';
            localStorage.setItem('1', 'one');

            // Non-masking prototype property safety
            localStorage.setItem('length', '999');
            localStorage.setItem('getItem', 'shadow');

            const keysBeforeDelete = Object.keys(localStorage).sort();
            const lenProp = localStorage.length;
            const lenItem = localStorage.getItem('length');
            const getItemIsFn = typeof localStorage.getItem === 'function';
            const getItemStored = localStorage.getItem('getItem');
            const betaDesc = Object.getOwnPropertyDescriptor(localStorage, 'beta');
            const inAlpha = 'alpha' in localStorage;
            const inMissing = 'missing_key' in localStorage;
            const inZero = '0' in localStorage;
            const zeroRead = localStorage[0];
            const zeroGet = localStorage.getItem('0');
            const oneRead = localStorage['1'];

            // sessionStorage is completely isolated from localStorage
            sessionStorage.setItem('alpha', 'session-only');
            const ssAlpha = sessionStorage.getItem('alpha');
            const lsAlpha = localStorage.getItem('alpha');

            // Delete via operator & removeItem
            delete localStorage.beta;
            delete localStorage[0];
            localStorage.removeItem('gamma');

            // Indexed defineProperty persists into DomState.storage, and deleting
            // a non-storage own accessor property is NOT swallowed by the deleter.
            Object.defineProperty(localStorage, '0', { value: 'def-zero' });
            const defZero = localStorage.getItem('0');
            delete localStorage[0];
            Object.defineProperty(localStorage, 'customAcc', {
                get() { return 42; },
                configurable: true,
            });
            const accBefore = localStorage.customAcc;
            const accDelOk = delete localStorage.customAcc;
            const accAfter = localStorage.customAcc;

            const afterDelete = {
                beta: localStorage.getItem('beta'),
                zero: localStorage.getItem('0'),
                gamma: localStorage.getItem('gamma'),
                inBeta: 'beta' in localStorage,
                defZero,
                accBefore,
                accDelOk,
                accAfterUndef: accAfter === undefined,
            };

            // 5 MiB quota enforcement (5_242_880 UTF-16 code units)
            localStorage.clear();
            const big = 'x'.repeat(5_242_881);
            let quotaSetItemName = '';
            try { localStorage.setItem('k', big); } catch (e) { quotaSetItemName = e.name; }
            let quotaPropName = '';
            try { localStorage.k2 = big; } catch (e) { quotaPropName = e.name; }

            // Exact quota boundary succeeds
            const exact = 'a'.repeat(5_242_879);
            localStorage.setItem('z', exact);
            const exactLen = localStorage.getItem('z').length;
            localStorage.clear();

            return JSON.stringify({
                lsInstanceOf: localStorage instanceof Storage,
                ssInstanceOf: sessionStorage instanceof Storage,
                sameIdentity: window.localStorage === window.localStorage,
                tag: Object.prototype.toString.call(localStorage),
                ctorErr,
                brandErr,
                winLsHasGet: typeof winLsDesc?.get === 'function' && winLsDesc.enumerable && winLsDesc.configurable,
                winSsHasGet: typeof winSsDesc?.get === 'function' && winSsDesc.enumerable && winSsDesc.configurable,
                setItemNative: Storage.prototype.setItem.toString().includes('[native code]'),
                setItemLen: Storage.prototype.setItem.length,
                getItemLen: Storage.prototype.getItem.length,
                keysBeforeDelete,
                lenProp,
                lenItem,
                getItemIsFn,
                getItemStored,
                betaDescOk: betaDesc?.value === '2' && betaDesc.enumerable && betaDesc.writable && betaDesc.configurable,
                inAlpha,
                inMissing,
                inZero,
                zeroRead,
                zeroGet,
                oneRead,
                ssAlpha,
                lsAlpha,
                afterDelete,
                quotaSetItemName,
                quotaPropName,
                exactLen,
                clearedLen: localStorage.length,
            });
        })()"#,
    );

    assert_eq!(v["lsInstanceOf"], true);
    assert_eq!(v["ssInstanceOf"], true);
    assert_eq!(v["sameIdentity"], true);
    assert_eq!(v["tag"], "[object Storage]");
    assert_illegal_ctor_and_brand(&v);
    assert_eq!(v["winLsHasGet"], true);
    assert_eq!(v["winSsHasGet"], true);
    assert_eq!(v["setItemNative"], true);
    assert_eq!(v["setItemLen"], 2);
    assert_eq!(v["getItemLen"], 1);
    assert_eq!(
        v["keysBeforeDelete"],
        serde_json::json!(["0", "1", "alpha", "beta", "gamma", "getItem", "length"])
    );
    assert_eq!(v["lenProp"], 7);
    assert_eq!(v["lenItem"], "999");
    assert_eq!(v["getItemIsFn"], true);
    assert_eq!(v["getItemStored"], "shadow");
    assert_eq!(v["betaDescOk"], true);
    assert_eq!(v["inAlpha"], true);
    assert_eq!(v["inMissing"], false);
    assert_eq!(v["inZero"], true);
    assert_eq!(v["zeroRead"], "zero");
    assert_eq!(v["zeroGet"], "zero");
    assert_eq!(v["oneRead"], "one");
    assert_eq!(v["ssAlpha"], "session-only");
    assert_eq!(v["lsAlpha"], "1");
    assert_eq!(v["afterDelete"]["beta"], Value::Null);
    assert_eq!(v["afterDelete"]["zero"], Value::Null);
    assert_eq!(v["afterDelete"]["gamma"], Value::Null);
    assert_eq!(v["afterDelete"]["inBeta"], false);
    assert_eq!(v["afterDelete"]["defZero"], "def-zero");
    assert_eq!(v["afterDelete"]["accBefore"], 42);
    assert_eq!(v["afterDelete"]["accDelOk"], true);
    assert_eq!(v["afterDelete"]["accAfterUndef"], true);
    assert_eq!(v["quotaSetItemName"], "QuotaExceededError");
    assert_eq!(v["quotaPropName"], "QuotaExceededError");
    assert_eq!(v["exactLen"], 5_242_879);
    assert_eq!(v["clearedLen"], 0);
}

#[tokio::test]
async fn storage_event_inheritance_init_validation_and_dispatch() {
    let mut page = page_at("https://shop.example/").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            let noArgErr = '';
            try { new StorageEvent(); } catch (e) { noArgErr = e.name; }
            let badAreaErr = '';
            try { new StorageEvent('storage', { storageArea: {} }); } catch (e) { badAreaErr = e.name; }

            const def = new StorageEvent('storage');
            const emptyStr = new StorageEvent('storage', {
                key: '',
                oldValue: '',
                newValue: null,
                url: 'https://shop.example/a',
                storageArea: localStorage,
                bubbles: true,
                cancelable: true,
            });

            def.initStorageEvent('storage', true, false, 'k', 'old', 'new', 'https://shop.example/b', sessionStorage);

            let receivedKey = null;
            window.addEventListener('storage', (e) => {
                receivedKey = e.key;
                // initStorageEvent during dispatch is ignored per WHATWG spec
                e.initStorageEvent('mutated', false, false, 'bad');
            });
            window.dispatchEvent(def);

            return JSON.stringify({
                ctorProtoIsEvent: Object.getPrototypeOf(StorageEvent) === Event,
                protoIsEventProto: Object.getPrototypeOf(StorageEvent.prototype) === Event.prototype,
                ctorLen: StorageEvent.length,
                isNative: StorageEvent.toString().includes('[native code]'),
                tag: Object.prototype.toString.call(def),
                noArgErr,
                badAreaErr,
                emptyKey: emptyStr.key,
                emptyOld: emptyStr.oldValue,
                emptyNew: emptyStr.newValue,
                emptyUrl: emptyStr.url,
                areaIsLs: emptyStr.storageArea === localStorage,
                initBubbles: def.bubbles,
                initCancelable: def.cancelable,
                initKey: def.key,
                initOld: def.oldValue,
                initNew: def.newValue,
                initUrl: def.url,
                initAreaIsSs: def.storageArea === sessionStorage,
                receivedKey,
                unchangedAfterDispatch: def.type === 'storage' && def.key === 'k',
            });
        })()"#,
    );

    assert_eq!(v["ctorProtoIsEvent"], true);
    assert_eq!(v["protoIsEventProto"], true);
    assert_eq!(v["ctorLen"], 1);
    assert_eq!(v["isNative"], true);
    assert_eq!(v["tag"], "[object StorageEvent]");
    assert_eq!(v["noArgErr"], "TypeError");
    assert_eq!(v["badAreaErr"], "TypeError");
    assert_eq!(v["emptyKey"], "");
    assert_eq!(v["emptyOld"], "");
    assert_eq!(v["emptyNew"], Value::Null);
    assert_eq!(v["emptyUrl"], "https://shop.example/a");
    assert_eq!(v["areaIsLs"], true);
    assert_eq!(v["initBubbles"], true);
    assert_eq!(v["initCancelable"], false);
    assert_eq!(v["initKey"], "k");
    assert_eq!(v["initOld"], "old");
    assert_eq!(v["initNew"], "new");
    assert_eq!(v["initUrl"], "https://shop.example/b");
    assert_eq!(v["initAreaIsSs"], true);
    assert_eq!(v["receivedKey"], "k");
    assert_eq!(v["unchangedAfterDispatch"], true);
}

#[tokio::test]
async fn history_native_stack_cloning_url_sync_and_warm_reset() {
    let mut page = page_at("https://spa.example/home").await;
    let v = eval_json_later(
        &mut page,
        r#"(async () => {
            const moved = (move) => new Promise((done) => {
                addEventListener('popstate', done, { once: true });
                move();
            });
            let ctorErr = '';
            try { new History(); } catch (e) { ctorErr = e.message; }
            let brandErr = '';
            try { History.prototype.pushState.call({}, null, ''); } catch (e) { brandErr = e.message; }
            let argErr = '';
            try { history.pushState({}); } catch (e) { argErr = e.name; }

            const input = { page: 1, nested: [10] };
            history.pushState(input, '', '/step-1?q=1');
            input.page = 999; // structuredClone must isolate stored state

            const afterPush1 = {
                len: history.length,
                statePage: history.state.page,
                pathname: location.pathname,
                search: location.search,
            };

            // Popping back to initial entry 0 must restore the original '/home' URL.
            await moved(() => history.back());
            const backToInitial = {
                state: history.state,
                pathname: location.pathname,
                href: location.href,
            };
            await moved(() => history.forward());

            let crossOriginErr = '';
            try { history.pushState({}, '', 'https://evil.other/phish'); } catch (e) { crossOriginErr = e.name; }

            history.pushState({ page: 2 }, '', '/step-2');
            await moved(() => history.back());
            const afterBack = { page: history.state.page, pathname: location.pathname };

            await moved(() => history.forward());
            const afterForward = { page: history.state.page, pathname: location.pathname };

            await moved(() => history.go(-1));
            history.replaceState({ page: 10 }, '', '/replaced');
            const afterReplace = { len: history.length, page: history.state.page, pathname: location.pathname };

            history.pushState({ page: 20 }, '', '/truncated-tail');
            const afterTruncate = { len: history.length, page: history.state.page };

            // scrollRestoration validation
            const srInit = history.scrollRestoration;
            history.scrollRestoration = 'manual';
            const srManual = history.scrollRestoration;
            history.scrollRestoration = 'bogus';
            const srAfterBogus = history.scrollRestoration;

            return JSON.stringify({
                isInstance: history instanceof History,
                tag: Object.prototype.toString.call(history),
                ctorErr,
                brandErr,
                argErr,
                pushLen: History.prototype.pushState.length,
                replaceLen: History.prototype.replaceState.length,
                pushNative: History.prototype.pushState.toString().includes('[native code]'),
                afterPush1,
                backToInitial,
                crossOriginErr,
                afterBack,
                afterForward,
                afterReplace,
                afterTruncate,
                srInit,
                srManual,
                srAfterBogus,
            });
        })()"#,
    )
    .await;

    assert_eq!(v["isInstance"], true);
    assert_eq!(v["tag"], "[object History]");
    assert_illegal_ctor_and_brand(&v);
    assert_eq!(v["argErr"], "TypeError");
    assert_eq!(v["pushLen"], 2);
    assert_eq!(v["replaceLen"], 2);
    assert_eq!(v["pushNative"], true);
    assert_eq!(v["afterPush1"]["len"], 2);
    assert_eq!(v["afterPush1"]["statePage"], 1);
    assert_eq!(v["afterPush1"]["pathname"], "/step-1");
    assert_eq!(v["afterPush1"]["search"], "?q=1");
    assert!(
        page.event_loop()
            .runtime_mut()
            .take_pending_navigation()
            .is_none()
    );
    assert_eq!(v["backToInitial"]["state"], Value::Null);
    assert_eq!(v["backToInitial"]["pathname"], "/home");
    assert_eq!(v["backToInitial"]["href"], "https://spa.example/home");
    assert_eq!(v["crossOriginErr"], "SecurityError");
    assert_eq!(v["afterBack"]["page"], 1);
    assert_eq!(v["afterBack"]["pathname"], "/step-1");
    assert_eq!(v["afterForward"]["page"], 2);
    assert_eq!(v["afterForward"]["pathname"], "/step-2");
    assert_eq!(v["afterReplace"]["len"], 3);
    assert_eq!(v["afterReplace"]["page"], 10);
    assert_eq!(v["afterReplace"]["pathname"], "/replaced");
    assert_eq!(v["afterTruncate"]["len"], 3);
    assert_eq!(v["afterTruncate"]["page"], 20);
    assert_eq!(v["srInit"], "auto");
    assert_eq!(v["srManual"], "manual");
    assert_eq!(v["srAfterBogus"], "manual");

    // Warm-reuse reset clears History stack & scrollRestoration natively
    page.event_loop().runtime_mut().reset_webidl_for_reuse();
    let after_reset = eval_json(
        &mut page,
        "JSON.stringify({ len: history.length, state: history.state, sr: history.scrollRestoration })",
    );
    assert_eq!(after_reset["len"], 1);
    assert_eq!(after_reset["state"], Value::Null);
    assert_eq!(after_reset["sr"], "auto");
}

#[tokio::test]
async fn location_unforgeable_chrome_layout_parsing_and_nav_signal() {
    let mut page = page_at("https://shop.example:8443/dir/page?a=1#top").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            let ctorErr = '';
            try { new Location(); } catch (e) { ctorErr = e.message; }
            let brandErr = '';
            try { location.toString.call({}); } catch (e) { brandErr = e.message; }

            const protoKeys = Object.getOwnPropertyNames(Location.prototype).sort();
            const hrefOwn = Object.getOwnPropertyDescriptor(location, 'href');
            const assignOwn = Object.getOwnPropertyDescriptor(location, 'assign');
            const toPrimOwn = Object.getOwnPropertyDescriptor(location, Symbol.toPrimitive);
            const winLocDesc = Object.getOwnPropertyDescriptor(window, 'location');

            const parts = {
                href: location.href,
                origin: location.origin,
                protocol: location.protocol,
                host: location.host,
                hostname: location.hostname,
                port: location.port,
                pathname: location.pathname,
                search: location.search,
                hash: location.hash,
                strCoerce: String(location),
                plusCoerce: '' + location,
                valueOfSelf: location.valueOf() === location,
                aoLen: location.ancestorOrigins.length,
                aoSameObj: location.ancestorOrigins === location.ancestorOrigins,
                aoItem: location.ancestorOrigins.item(0),
                aoContains: location.ancestorOrigins.contains('https://shop.example:8443'),
                aoIterLen: [...location.ancestorOrigins].length,
            };

            // Hash mutation must NOT trigger pending navigation
            location.hash = 'section-2';
            const afterHash = {
                hash: location.hash,
                href: location.href,
                noGlobalLeak: !('__pendingNavigation' in globalThis) && !('_chromia' in globalThis),
            };

            return JSON.stringify({
                isInstance: location instanceof Location,
                tag: Object.prototype.toString.call(location),
                ctorErr,
                brandErr,
                protoKeys,
                hrefUnforgeable: Boolean(hrefOwn && hrefOwn.enumerable && !hrefOwn.configurable && hrefOwn.get && hrefOwn.set),
                assignUnforgeable: Boolean(assignOwn && assignOwn.enumerable && !assignOwn.configurable && !assignOwn.writable && assignOwn.value.toString().includes('[native code]')),
                toPrimUnforgeable: Boolean(toPrimOwn && toPrimOwn.value === undefined && !toPrimOwn.writable && !toPrimOwn.enumerable && !toPrimOwn.configurable),
                winLocUnforgeable: Boolean(winLocDesc && winLocDesc.enumerable && !winLocDesc.configurable && winLocDesc.get && winLocDesc.set),
                parts,
                afterHash,
            });
        })()"#,
    );

    assert_eq!(v["isInstance"], true);
    assert_eq!(v["tag"], "[object Location]");
    assert_illegal_ctor_and_brand(&v);
    assert_eq!(v["protoKeys"], serde_json::json!(["constructor"]));
    assert_eq!(v["hrefUnforgeable"], true);
    assert_eq!(v["assignUnforgeable"], true);
    assert_eq!(v["toPrimUnforgeable"], true);
    assert_eq!(v["winLocUnforgeable"], true);
    assert_eq!(
        v["parts"]["href"],
        "https://shop.example:8443/dir/page?a=1#top"
    );
    assert_eq!(v["parts"]["origin"], "https://shop.example:8443");
    assert_eq!(v["parts"]["protocol"], "https:");
    assert_eq!(v["parts"]["host"], "shop.example:8443");
    assert_eq!(v["parts"]["hostname"], "shop.example");
    assert_eq!(v["parts"]["port"], "8443");
    assert_eq!(v["parts"]["pathname"], "/dir/page");
    assert_eq!(v["parts"]["search"], "?a=1");
    assert_eq!(v["parts"]["hash"], "#top");
    assert_eq!(
        v["parts"]["strCoerce"],
        "https://shop.example:8443/dir/page?a=1#top"
    );
    assert_eq!(
        v["parts"]["plusCoerce"],
        "https://shop.example:8443/dir/page?a=1#top"
    );
    assert_eq!(v["parts"]["valueOfSelf"], true);
    assert_eq!(v["parts"]["aoLen"], 0);
    assert_eq!(v["parts"]["aoSameObj"], true);
    assert_eq!(v["parts"]["aoItem"], Value::Null);
    assert_eq!(v["parts"]["aoContains"], false);
    assert_eq!(v["parts"]["aoIterLen"], 0);
    assert_eq!(v["afterHash"]["hash"], "#section-2");
    assert_eq!(
        v["afterHash"]["href"],
        "https://shop.example:8443/dir/page?a=1#section-2"
    );
    assert_eq!(v["afterHash"]["noGlobalLeak"], true);
    assert!(
        page.event_loop()
            .runtime_mut()
            .take_pending_navigation()
            .is_none()
    );

    // The address stays until the other document is there, here and below.
    let here = "https://shop.example:8443/dir/page?a=1#section-2";
    let href = page.evaluate("location.href = 'about:blank'; location.href");
    assert_eq!(href.unwrap(), here);
    assert_pending_nav(&mut page, "about:blank", "assign");

    // assign / replace / reload raise Rust OpState pending_navigation
    page.evaluate("location.assign('https://next.example/p1')")
        .unwrap();
    assert_pending_nav(&mut page, "https://next.example/p1", "assign");
    page.evaluate("location.replace('https://next.example/p2')")
        .unwrap();
    assert_pending_nav(&mut page, "https://next.example/p2", "replace");
    page.evaluate("location.reload()").unwrap();
    assert_pending_nav(&mut page, here, "reload");

    // Verify NavSignal was raised directly in OpState
    assert!(page.event_loop().runtime_mut().nav_pending());
}

#[tokio::test]
async fn worker_scope_does_not_leak_window_only_nav_storage_interfaces() {
    let mut rt = create_worker_runtime(Some(presets::chrome_160_macos()), true);
    let val = rt
        .execute_script(
            "<test>",
            r#"JSON.stringify({
                History: typeof globalThis.History,
                history: typeof globalThis.history,
                Location: typeof globalThis.Location,
                Storage: typeof globalThis.Storage,
                StorageEvent: typeof globalThis.StorageEvent,
                localStorage: typeof globalThis.localStorage,
                sessionStorage: typeof globalThis.sessionStorage,
            })"#,
        )
        .expect("worker script");
    let raw: String = {
        let __ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), __ctx);
        let local = v8::Local::new(scope, val);
        local.to_rust_string_lossy(scope)
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for key in [
        "History",
        "history",
        "Location",
        "Storage",
        "StorageEvent",
        "localStorage",
        "sessionStorage",
    ] {
        assert_eq!(
            parsed[key], "undefined",
            "Window-only '{key}' leaked into DedicatedWorkerGlobalScope: {parsed}"
        );
    }
}

#[tokio::test]
async fn cyclic_history_and_storage_event_gc_reclamation() {
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            stealth_profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        },
    );

    // Push cyclic JS graphs into History and create cyclic StorageEvents,
    // then clear and trigger GC — WebIdlStore live_count must stay bounded.
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 150; i++) {
                const ev = new StorageEvent('storage', {
                    key: 'k' + i,
                    oldValue: 'a',
                    newValue: 'b',
                    storageArea: localStorage,
                });
                ev.selfRef = ev;
            }
            for (let i = 0; i < 50; i++) {
                const node = { i };
                node.self = node;
                history.pushState(node, '');
            }
            history.replaceState(null, '');
        })()"#,
        None,
    )
    .expect("allocate cyclic objects");

    rt.reset_webidl_for_reuse();
    for _ in 0..3 {
        rt.collect_garbage();
    }

    let live = {
        let __ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), __ctx);
        chromia::js_runtime::webidl::store::WebIdlStore::live_count(scope)
    };
    assert!(
        live < 60,
        "expected cyclic StorageEvent/History instances to be reclaimed by V8 GC, still live: {live}"
    );
}

#[tokio::test]
async fn location_component_setters_page_reset_and_zero_stealth_leaks() {
    let start = "http://alpha.example:8080/one?k=1#h1";
    let mut page = page_at(start).await;
    for (script, goes_to) in [
        (
            "location.pathname = 'two/three'",
            "http://alpha.example:8080/two/three?k=1#h1",
        ),
        (
            "location.search = 'x=42'",
            "http://alpha.example:8080/one?x=42#h1",
        ),
        (
            "location.port = '9090'",
            "http://alpha.example:9090/one?k=1#h1",
        ),
        (
            "location.hostname = 'beta.example'",
            "http://beta.example:8080/one?k=1#h1",
        ),
        (
            "location.host = 'beta.example:1'",
            "http://beta.example:1/one?k=1#h1",
        ),
        (
            "location.protocol = 'https:'",
            "https://alpha.example:8080/one?k=1#h1",
        ),
        (
            "window.location = 'https://gamma.example/final'",
            "https://gamma.example/final",
        ),
    ] {
        let href = page.evaluate(&format!("{script}; location.href")).unwrap();
        assert_eq!(href, start, "{script}");
        assert_pending_nav(&mut page, goes_to, "assign");
    }

    // Zero __bo_ / __pendingNavigation internal own property leaks on window
    let leaked = eval_json(
        &mut page,
        r#"JSON.stringify(Object.getOwnPropertyNames(window).filter(
            (k) => k.startsWith('__bo_') || k === '__pendingNavigation'
        ))"#,
    );
    assert_eq!(leaked, serde_json::json!([]));

    // Verify full Page::reset_for_reuse resets native History + Location cleanly
    // AND subsequent pushState + back() restores the reused page's initial URL.
    page.evaluate("history.pushState({ n: 7 }, '', '/sub'); history.scrollRestoration = 'manual';")
        .unwrap();
    page.reset_for_reuse();
    assert!(
        page.event_loop()
            .runtime_mut()
            .take_pending_navigation()
            .is_none()
    );
    let after_page_reset = eval_json(
        &mut page,
        r#"JSON.stringify({
            histLen: history.length,
            histState: history.state,
            scrollRest: history.scrollRestoration,
            locHref: location.href,
        })"#,
    );
    assert_eq!(after_page_reset["histLen"], 1);
    assert_eq!(after_page_reset["histState"], Value::Null);
    assert_eq!(after_page_reset["scrollRest"], "auto");
    assert_eq!(after_page_reset["locHref"], "about:blank");

    page.reload_html("<p>reused</p>", "https://reused.example/start");
    let back = page
        .evaluate_with_options(
            r#"new Promise((done) => {
                addEventListener('popstate', () => done(location.pathname));
                history.pushState({ step: 1 }, '', '/pushed');
                history.back();
            })"#,
            true,
            std::time::Duration::from_secs(5),
        )
        .await;
    assert_eq!(back.unwrap(), "/start");

    // Verify `create_child_realm` gets realm-distinct native History/Location/
    // Storage/StorageEvent WITHOUT leaking `globalThis.__pendingNavigation`.
    let child_ok = {
        let rt = page.event_loop().runtime_mut().inner();
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = ["History", "Location", "Storage", "StorageEvent"]
            .into_iter()
            .all(|name| {
                let k = v8::String::new(scope, name).unwrap();
                let pv = parent_global.get(scope, k.into()).unwrap();
                let cv = child_global.get(scope, k.into()).unwrap();
                pv.is_function() && cv.is_function() && !pv.strict_equals(cv)
            });

        let cscope = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cscope,
            r#"!('__pendingNavigation' in globalThis)
                && !Object.getOwnPropertyNames(globalThis).includes('__pendingNavigation')
                && (location instanceof Location)
                && (location.ancestorOrigins === location.ancestorOrigins)
                && (history instanceof History)
                && (localStorage instanceof Storage)
                && (sessionStorage instanceof Storage)"#,
        )
        .unwrap();
        let script = v8::Script::compile(cscope, src, None).unwrap();
        let res = script.run(cscope).unwrap();
        distinct && res.boolean_value(cscope)
    };
    assert!(
        child_ok,
        "child realm must have distinct native nav/storage APIs and zero __pendingNavigation leak"
    );
}
