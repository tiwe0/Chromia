//! Comprehensive integration tests for Wave 6 native V8 IndexedDB Engine
//! (`[Exposed=(Window,Worker)]`, `InterfaceId 158..=168`):
//! - All 11 WebIDL interfaces, prototype chains, descriptors, brand checks
//! - W3C key ordering (`Number < Date < String < Binary < Array`), `IDBKeyRange`, `cmp`
//! - Full CRUD, nested `autoIncrement` `keyPath`, compound `keyPath`, unique &
//!   `multiEntry` indexes, `getAllRecords`, structured-clone fidelity
//! - Cursors (`next`/`nextunique`/`prev`/`prevunique`/`advance`/`continue`/
//!   `continuePrimaryKey`/`update`/`delete`) & `openKeyCursor`
//! - Atomic `IDBTransaction.abort()` rollback (`readwrite` & `versionchange`)
//! - Direct Rust `OpState` `export_state`/`import_state`/`estimated_usage_bytes`
//! - Child V8 realms & 100-graph cyclic GC reclamation (`WebIdlStore::live_count`)

use std::time::Duration;

use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl::indexeddb::{
    estimated_usage_bytes, export_state, import_state,
};
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::{webidl, BrowserJsRuntime};
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};

#[tokio::test]
async fn indexeddb_surface_descriptors_and_brand_checks() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://idb.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let raw = page
        .evaluate(
            r#"(() => {
                const errName = (fn) => { try { fn(); return 'OK'; } catch (e) { return e.name; } };
                const names = [
                    'IDBFactory', 'IDBRequest', 'IDBOpenDBRequest', 'IDBDatabase',
                    'IDBTransaction', 'IDBObjectStore', 'IDBIndex', 'IDBCursor',
                    'IDBCursorWithValue', 'IDBKeyRange', 'IDBVersionChangeEvent'
                ];
                const allNative = names.every((n) => {
                    const C = window[n];
                    return typeof C === 'function'
                        && C.toString().includes('[native code]')
                        && Object.getOwnPropertyDescriptor(window, n).enumerable === false;
                });

                const idbDesc = Object.getOwnPropertyDescriptor(window, 'indexedDB');
                const vce = new IDBVersionChangeEvent('upgradeneeded', {
                    oldVersion: 1, newVersion: 3, dataLoss: 'total', dataLossMessage: 'rebuilt'
                });
                const vceDef = new IDBVersionChangeEvent('blocked');

                // Pending IDBRequest throws InvalidStateError when reading result/error
                const pendingReq = indexedDB.open('pending-brand-check', 1);
                const pendingResultErr = errName(() => pendingReq.result);
                const pendingErrorErr = errName(() => pendingReq.error);

                return JSON.stringify({
                    allNative,
                    idbInstance: indexedDB instanceof IDBFactory,
                    idbSameRef: indexedDB === window.indexedDB,
                    idbDescEnum: idbDesc.enumerable,
                    idbDescCfg: idbDesc.configurable,
                    idbDescGet: typeof idbDesc.get === 'function' && idbDesc.get.name === 'get indexedDB',
                    idbDescSet: idbDesc.set === undefined,
                    chains: {
                        openReq: Object.getPrototypeOf(IDBOpenDBRequest.prototype) === IDBRequest.prototype,
                        reqEt: Object.getPrototypeOf(IDBRequest.prototype) === EventTarget.prototype,
                        dbEt: Object.getPrototypeOf(IDBDatabase.prototype) === EventTarget.prototype,
                        txEt: Object.getPrototypeOf(IDBTransaction.prototype) === EventTarget.prototype,
                        curVal: Object.getPrototypeOf(IDBCursorWithValue.prototype) === IDBCursor.prototype,
                        vceEv: Object.getPrototypeOf(IDBVersionChangeEvent.prototype) === Event.prototype,
                    },
                    illegalCtors: {
                        factory: errName(() => new IDBFactory()),
                        req: errName(() => new IDBRequest()),
                        openReq: errName(() => new IDBOpenDBRequest()),
                        db: errName(() => new IDBDatabase()),
                        tx: errName(() => new IDBTransaction()),
                        store: errName(() => new IDBObjectStore()),
                        idx: errName(() => new IDBIndex()),
                        cur: errName(() => new IDBCursor()),
                        curVal: errName(() => new IDBCursorWithValue()),
                        kr: errName(() => new IDBKeyRange()),
                    },
                    brands: {
                        open: errName(() => IDBFactory.prototype.open.call({})),
                        includes: errName(() => IDBKeyRange.prototype.includes.call({}, 1)),
                        reqResult: errName(() => Object.getOwnPropertyDescriptor(IDBRequest.prototype, 'result').get.call({})),
                        vceOld: errName(() => Object.getOwnPropertyDescriptor(IDBVersionChangeEvent.prototype, 'oldVersion').get.call({})),
                    },
                    vce: {
                        isEv: vce instanceof Event && vce instanceof IDBVersionChangeEvent,
                        oldV: vce.oldVersion,
                        newV: vce.newVersion,
                        dl: vce.dataLoss,
                        dlm: vce.dataLossMessage,
                        defOld: vceDef.oldVersion,
                        defNew: vceDef.newVersion,
                        defDl: vceDef.dataLoss,
                        defDlm: vceDef.dataLossMessage,
                        badDl: errName(() => new IDBVersionChangeEvent('x', { dataLoss: 'invalid' })),
                    },
                    pendingReadyState: pendingReq.readyState,
                    pendingResultErr,
                    pendingErrorErr,
                });
            })()"#,
        )
        .expect("eval surface check");

    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(v["allNative"], true, "{v}");
    assert_eq!(v["idbInstance"], true, "{v}");
    assert_eq!(v["idbSameRef"], true, "{v}");
    assert_eq!(v["idbDescEnum"], true, "{v}");
    assert_eq!(v["idbDescCfg"], true, "{v}");
    assert_eq!(v["idbDescGet"], true, "{v}");
    assert_eq!(v["idbDescSet"], true, "{v}");
    for k in ["openReq", "reqEt", "dbEt", "txEt", "curVal", "vceEv"] {
        assert_eq!(v["chains"][k], true, "chain {k}: {v}");
    }
    for k in [
        "factory", "req", "openReq", "db", "tx", "store", "idx", "cur", "curVal", "kr",
    ] {
        assert_eq!(v["illegalCtors"][k], "TypeError", "ctor {k}: {v}");
    }
    for k in ["open", "includes", "reqResult", "vceOld"] {
        assert_eq!(v["brands"][k], "TypeError", "brand {k}: {v}");
    }
    assert_eq!(v["vce"]["isEv"], true, "{v}");
    assert_eq!(v["vce"]["oldV"], 1, "{v}");
    assert_eq!(v["vce"]["newV"], 3, "{v}");
    assert_eq!(v["vce"]["dl"], "total", "{v}");
    assert_eq!(v["vce"]["dlm"], "rebuilt", "{v}");
    assert_eq!(v["vce"]["defOld"], 0, "{v}");
    assert_eq!(v["vce"]["defNew"], serde_json::Value::Null, "{v}");
    assert_eq!(v["vce"]["defDl"], "none", "{v}");
    assert_eq!(v["vce"]["defDlm"], "", "{v}");
    assert_eq!(v["vce"]["badDl"], "TypeError", "{v}");
    assert_eq!(v["pendingReadyState"], "pending", "{v}");
    assert_eq!(v["pendingResultErr"], "InvalidStateError", "{v}");
    assert_eq!(v["pendingErrorErr"], "InvalidStateError", "{v}");
}

#[tokio::test]
async fn indexeddb_key_ordering_key_range_and_cmp() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://idb-keys.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let raw = page
        .evaluate(
            r#"(() => {
                const errName = (fn) => { try { fn(); return 'OK'; } catch (e) { return e.name; } };
                const bin1 = new Uint8Array([1, 2]);
                const bin2 = new Uint8Array([1, 3]).buffer;
                const d1 = new Date(1000);
                const d2 = new Date(2000);
                const cyc = [];
                cyc.push(cyc);
                const sparse = [1, , 3];

                const rOnly = IDBKeyRange.only(10);
                const rLo = IDBKeyRange.lowerBound(5, true);
                const rHi = IDBKeyRange.upperBound(5, false);
                const rBnd = IDBKeyRange.bound('a', 'c', false, true);

                return JSON.stringify({
                    // Type hierarchy: Number < Date < String < Binary < Array
                    numLtDate: indexedDB.cmp(999999, d1),
                    dateLtStr: indexedDB.cmp(d2, ''),
                    strLtBin: indexedDB.cmp('zzz', bin1),
                    binLtArr: indexedDB.cmp(bin2, []),
                    negZeroEq: indexedDB.cmp(-0, 0),
                    dateOrd: indexedDB.cmp(d1, d2),
                    binOrd: indexedDB.cmp(bin1, bin2),
                    arrOrd: indexedDB.cmp([1, 'a'], [1, 'b']),
                    arrPrefix: indexedDB.cmp([1], [1, 0]),
                    invalidKeys: {
                        nan: errName(() => indexedDB.cmp(NaN, 1)),
                        badDate: errName(() => indexedDB.cmp(new Date(NaN), 1)),
                        bool: errName(() => indexedDB.cmp(true, 1)),
                        obj: errName(() => indexedDB.cmp({}, 1)),
                        cyclic: errName(() => indexedDB.cmp(cyc, 1)),
                        sparse: errName(() => indexedDB.cmp(sparse, 1)),
                    },
                    ranges: {
                        onlyOk: rOnly instanceof IDBKeyRange && rOnly.lower === 10 && rOnly.upper === 10 && !rOnly.lowerOpen && !rOnly.upperOpen && rOnly.includes(10) && !rOnly.includes(11),
                        loOk: rLo.lower === 5 && rLo.upper === undefined && rLo.lowerOpen === true && rLo.upperOpen === true && !rLo.includes(5) && rLo.includes(6),
                        hiOk: rHi.lower === undefined && rHi.upper === 5 && rHi.lowerOpen === true && rHi.upperOpen === false && rHi.includes(5) && !rHi.includes(6),
                        bndOk: rBnd.includes('a') && rBnd.includes('b') && !rBnd.includes('c'),
                        badInvert: errName(() => IDBKeyRange.bound(5, 2)),
                        badEqOpen: errName(() => IDBKeyRange.bound(3, 3, true, false)),
                        badInclude: errName(() => rOnly.includes(NaN)),
                    },
                });
            })()"#,
        )
        .expect("eval key checks");

    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(v["numLtDate"], -1, "{v}");
    assert_eq!(v["dateLtStr"], -1, "{v}");
    assert_eq!(v["strLtBin"], -1, "{v}");
    assert_eq!(v["binLtArr"], -1, "{v}");
    assert_eq!(v["negZeroEq"], 0, "{v}");
    assert_eq!(v["dateOrd"], -1, "{v}");
    assert_eq!(v["binOrd"], -1, "{v}");
    assert_eq!(v["arrOrd"], -1, "{v}");
    assert_eq!(v["arrPrefix"], -1, "{v}");
    for k in ["nan", "badDate", "bool", "obj", "cyclic", "sparse"] {
        assert_eq!(v["invalidKeys"][k], "DataError", "invalidKey {k}: {v}");
    }
    assert_eq!(v["ranges"]["onlyOk"], true, "{v}");
    assert_eq!(v["ranges"]["loOk"], true, "{v}");
    assert_eq!(v["ranges"]["hiOk"], true, "{v}");
    assert_eq!(v["ranges"]["bndOk"], true, "{v}");
    assert_eq!(v["ranges"]["badInvert"], "DataError", "{v}");
    assert_eq!(v["ranges"]["badEqOpen"], "DataError", "{v}");
    assert_eq!(v["ranges"]["badInclude"], "DataError", "{v}");
}

#[tokio::test]
async fn indexeddb_crud_indexes_cursors_and_abort_rollback() {
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://idb-full.example/index.html",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page");

    let script = r#"(async () => {
        const reqP = (r) => new Promise((res, rej) => {
            r.onsuccess = () => res(r.result);
            r.onerror = () => rej(r.error);
        });
        const txP = (tx) => new Promise((res, rej) => {
            tx.oncomplete = () => res('complete');
            tx.onabort = () => res('abort');
            tx.onerror = (e) => { if (!e.defaultPrevented) rej(tx.error); };
        });

        // 1. Open v1, create stores + unique + multiEntry indexes
        let upgInfo = null;
        const open1 = indexedDB.open('app_db', 1);
        open1.onupgradeneeded = (e) => {
            upgInfo = { isVce: e instanceof IDBVersionChangeEvent, oldV: e.oldVersion, newV: e.newVersion };
            const db = open1.result;
            const users = db.createObjectStore('users', { keyPath: 'id', autoIncrement: true });
            users.createIndex('by_email', 'email', { unique: true });
            users.createIndex('by_tag', 'tags', { multiEntry: true });
            db.createObjectStore('compound', { keyPath: ['dept', 'num'] });
            db.createObjectStore('kv');
        };
        const db = await reqP(open1);

        // 2. Write records + test unique ConstraintError & structured clone fidelity
        const tx1 = db.transaction(['users', 'compound', 'kv'], 'readwrite', { durability: 'strict' });
        const users = tx1.objectStore('users');
        const id1 = await reqP(users.add({ email: 'a@x.io', name: 'Alice', tags: ['eng', 'rust'] }));
        const id2 = await reqP(users.add({ email: 'b@x.io', name: 'Bob', tags: ['eng', 'web'] }));
        const id3 = await reqP(users.add({ email: 'c@x.io', name: 'Carol', tags: ['ops'] }));
        // Duplicate unique index must fail with ConstraintError; preventDefault keeps tx alive
        const dupReq = users.add({ email: 'a@x.io', name: 'Dup', tags: [] });
        const dupErr = await new Promise((res) => {
            dupReq.onerror = (e) => { e.preventDefault(); res(dupReq.error.name); };
        });

        // Compound keyPath & structured-clone graph (Map, Date, Uint8Array, cyclic)
        const comp = tx1.objectStore('compound');
        await reqP(comp.put({ dept: 'eng', num: 2, label: 'E2' }));
        await reqP(comp.put({ dept: 'eng', num: 1, label: 'E1' }));
        const cycVal = { m: new Map([['k', 7]]), d: new Date(1700000000000), u: new Uint8Array([4, 5]), r: new DOMRect(1, 2, 3, 4) };
        cycVal.self = cycVal;
        await reqP(tx1.objectStore('kv').put(cycVal, 'rich'));
        const tx1State = await txP(tx1);

        // 3. Index queries, multiEntry, getAllRecords, compound key ordering
        const tx2 = db.transaction(['users', 'compound', 'kv'], 'readonly');
        const u2 = tx2.objectStore('users');
        const byEmail = await reqP(u2.index('by_email').get('b@x.io'));
        const byEmailKey = await reqP(u2.index('by_email').getKey('b@x.io'));
        const engUsers = await reqP(u2.index('by_tag').getAll('eng'));
        const engRecs = await reqP(u2.index('by_tag').getAllRecords({ query: 'eng', direction: 'prev' }));
        const nextUniqRecs = await reqP(u2.index('by_tag').getAllRecords({ direction: 'nextunique' }));
        const prevUniqRecs = await reqP(u2.index('by_tag').getAllRecords({ direction: 'prevunique' }));
        const compKeys = await reqP(tx2.objectStore('compound').getAllKeys());
        const richBack = await reqP(tx2.objectStore('kv').get('rich'));
        await txP(tx2);

        // 4. Cursors: next, prev, nextunique, advance, continue, continuePrimaryKey, openKeyCursor, update, delete
        const tx3 = db.transaction(['users'], 'readwrite');
        const u3 = tx3.objectStore('users');
        const tagNextUnique = [];
        await new Promise((res) => {
            const cr = u3.index('by_tag').openKeyCursor(null, 'nextunique');
            cr.onsuccess = () => {
                const c = cr.result;
                if (!c) { res(); return; }
                tagNextUnique.push([c.key, c.primaryKey, c instanceof IDBCursor && !(c instanceof IDBCursorWithValue)]);
                c.continue();
            };
        });
        const advancedKeys = [];
        await new Promise((res) => {
            const cr = u3.openCursor();
            let first = true;
            cr.onsuccess = () => {
                const c = cr.result;
                if (!c) { res(); return; }
                advancedKeys.push(c.key);
                if (first) { first = false; c.advance(2); } else { c.continue(); }
            };
        });
        const cpkHits = [];
        await new Promise((res) => {
            const cr = u3.index('by_tag').openCursor();
            let jumped = false;
            cr.onsuccess = () => {
                const c = cr.result;
                if (!c) { res(); return; }
                cpkHits.push([c.key, c.primaryKey]);
                if (!jumped) { jumped = true; c.continuePrimaryKey('eng', id2); } else { c.continue(); }
            };
        });
        const prevUpdated = [];
        await new Promise((res) => {
            const cr = u3.openCursor(null, 'prev');
            cr.onsuccess = () => {
                const c = cr.result;
                if (!c) { res(); return; }
                prevUpdated.push(c.key);
                if (c.key === id2) {
                    c.update({ id: id2, email: 'b@x.io', name: 'Bobby', tags: ['eng', 'web'] });
                } else if (c.key === id3) {
                    c.delete();
                }
                c.continue();
            };
        });
        await txP(tx3);

        // Verify cursor update & delete persisted
        const tx4 = db.transaction(['users'], 'readonly');
        const namesAfterCur = (await reqP(tx4.objectStore('users').getAll())).map((x) => x.name);
        await txP(tx4);

        // 5. Transaction abort rollback (readwrite)
        const txAbort = db.transaction(['users'], 'readwrite');
        txAbort.objectStore('users').put({ id: 99, email: 'ghost@x.io', name: 'Ghost', tags: [] });
        txAbort.abort();
        const abortStatus = await new Promise((res) => {
            txAbort.onabort = () => res('abort');
        });
        const txAfterAbort = db.transaction(['users'], 'readonly');
        const ghostAfterAbort = await reqP(txAfterAbort.objectStore('users').get(99));
        await txP(txAfterAbort);

        // 6. Upgrade v2 (rename store + live IDBIndex handle + tx.objectStoreNames + rename index), VersionError, createIndex unique abort
        db.close();
        let renameTxOk = false;
        let renamedIdxQueryName = null;
        const openV2 = indexedDB.open('app_db', 2);
        openV2.onupgradeneeded = () => {
            const uStore = openV2.transaction.objectStore('users');
            const existingEmailIdx = uStore.index('by_email');
            uStore.name = 'members';
            renameTxOk = openV2.transaction.objectStoreNames.contains('members')
                && !openV2.transaction.objectStoreNames.contains('users');
            existingEmailIdx.get('a@x.io').onsuccess = (ev) => { renamedIdxQueryName = ev.target.result?.name ?? null; };
            uStore.index('by_tag').name = 'by_label';
            openV2.result.createObjectStore('temp_store');
            openV2.result.deleteObjectStore('temp_store');
        };
        const db2 = await reqP(openV2);
        const renamedIdxHasLabel = db2.transaction('members').objectStore('members').indexNames.contains('by_label');
        db2.close();

        // createIndex violating unique constraint still returns an IDBIndex handle with metadata before aborting tx
        let uniqIdxReturned = null;
        const openUniqFail = indexedDB.open('uniq_idx_db', 1);
        openUniqFail.onupgradeneeded = () => {
            const s = openUniqFail.result.createObjectStore('s', { keyPath: 'id' });
            s.put({ id: 1, code: 'D' });
            s.put({ id: 2, code: 'D' });
            const idx = s.createIndex('u_code', 'code', { unique: true });
            uniqIdxReturned = { isIdx: idx instanceof IDBIndex, name: idx.name, keyPath: idx.keyPath, unique: idx.unique };
        };
        const uniqFailErr = await new Promise((res) => { openUniqFail.onerror = () => res(openUniqFail.error.name); });

        const openBadVer = indexedDB.open('app_db', 1);
        const versionDowngradeErr = await new Promise((res) => {
            openBadVer.onerror = () => res(openBadVer.error.name);
        });

        const openAbortUpg = indexedDB.open('app_db', 3);
        openAbortUpg.onupgradeneeded = () => {
            openAbortUpg.result.createObjectStore('rolled_back');
            openAbortUpg.transaction.abort();
        };
        const abortedUpgErr = await new Promise((res) => {
            openAbortUpg.onerror = () => res(openAbortUpg.error.name);
        });
        const dbsBeforeDel = await indexedDB.databases();

        const delReq = indexedDB.deleteDatabase('app_db');
        const delEv = await new Promise((res) => {
            delReq.onsuccess = (e) => res({ isVce: e instanceof IDBVersionChangeEvent, oldV: e.oldVersion, newV: e.newVersion });
        });
        const dbsAfterDel = await indexedDB.databases();

        globalThis.__idbFull = JSON.stringify({
            upgInfo,
            ids: [id1, id2, id3],
            dupErr,
            tx1State,
            txDurability: tx1.durability,
            byEmailName: byEmail?.name,
            byEmailKey,
            engCount: engUsers.length,
            engRecsRevPks: engRecs.map((r) => r.primaryKey),
            nextUniqRecs: nextUniqRecs.map((r) => [r.key, r.primaryKey]),
            prevUniqRecs: prevUniqRecs.map((r) => [r.key, r.primaryKey]),
            compKeys,
            richOk: richBack.self === richBack
                && richBack.m instanceof Map && richBack.m.get('k') === 7
                && richBack.d instanceof Date && richBack.d.getTime() === 1700000000000
                && richBack.u instanceof Uint8Array && richBack.u[1] === 5
                && richBack.r instanceof DOMRect && richBack.r.width === 3,
            tagNextUnique,
            advancedKeys,
            cpkHits,
            prevUpdated,
            namesAfterCur,
            abortStatus,
            ghostAfterAbort: ghostAfterAbort === undefined,
            renameTxOk,
            renamedIdxQueryName,
            renamedIdxHasLabel,
            uniqIdxReturned,
            uniqFailErr,
            versionDowngradeErr,
            abortedUpgErr,
            dbsBeforeDel,
            delEv,
            dbsAfterDel,
        });
    })()"#;

    page.evaluate_async(script, Duration::from_secs(5))
        .await
        .expect("run full IDB test");
    let raw = page.evaluate("globalThis.__idbFull || ''").unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");

    assert_eq!(v["upgInfo"]["isVce"], true, "{v}");
    assert_eq!(v["upgInfo"]["oldV"], 0, "{v}");
    assert_eq!(v["upgInfo"]["newV"], 1, "{v}");
    assert_eq!(v["ids"], serde_json::json!([1, 2, 3]), "{v}");
    assert_eq!(v["dupErr"], "ConstraintError", "{v}");
    assert_eq!(v["tx1State"], "complete", "{v}");
    assert_eq!(v["txDurability"], "strict", "{v}");
    assert_eq!(v["byEmailName"], "Bob", "{v}");
    assert_eq!(v["byEmailKey"], 2, "{v}");
    assert_eq!(v["engCount"], 2, "{v}");
    assert_eq!(v["engRecsRevPks"], serde_json::json!([2, 1]), "{v}");
    assert_eq!(
        v["nextUniqRecs"],
        serde_json::json!([["eng", 1], ["ops", 3], ["rust", 1], ["web", 2]]),
        "{v}"
    );
    assert_eq!(
        v["prevUniqRecs"],
        serde_json::json!([["web", 2], ["rust", 1], ["ops", 3], ["eng", 1]]),
        "{v}"
    );
    assert_eq!(
        v["compKeys"],
        serde_json::json!([["eng", 1], ["eng", 2]]),
        "{v}"
    );
    assert_eq!(v["richOk"], true, "{v}");
    assert_eq!(
        v["tagNextUnique"],
        serde_json::json!([
            ["eng", 1, true],
            ["ops", 3, true],
            ["rust", 1, true],
            ["web", 2, true]
        ]),
        "{v}"
    );
    assert_eq!(v["advancedKeys"], serde_json::json!([1, 3]), "{v}");
    assert_eq!(
        v["cpkHits"],
        serde_json::json!([["eng", 1], ["eng", 2], ["ops", 3], ["rust", 1], ["web", 2]]),
        "{v}"
    );
    assert_eq!(v["prevUpdated"], serde_json::json!([3, 2, 1]), "{v}");
    assert_eq!(
        v["namesAfterCur"],
        serde_json::json!(["Alice", "Bobby"]),
        "{v}"
    );
    assert_eq!(v["abortStatus"], "abort", "{v}");
    assert_eq!(v["ghostAfterAbort"], true, "{v}");
    assert_eq!(v["renameTxOk"], true, "{v}");
    assert_eq!(v["renamedIdxQueryName"], "Alice", "{v}");
    assert_eq!(v["renamedIdxHasLabel"], true, "{v}");
    assert_eq!(
        v["uniqIdxReturned"],
        serde_json::json!({"isIdx": true, "name": "u_code", "keyPath": "code", "unique": true}),
        "{v}"
    );
    assert_eq!(v["uniqFailErr"], "AbortError", "{v}");
    assert_eq!(v["versionDowngradeErr"], "VersionError", "{v}");
    assert_eq!(v["abortedUpgErr"], "AbortError", "{v}");
    assert_eq!(
        v["dbsBeforeDel"],
        serde_json::json!([{"name": "app_db", "version": 2}]),
        "{v}"
    );
    assert_eq!(v["delEv"]["isVce"], true, "{v}");
    assert_eq!(v["delEv"]["oldV"], 2, "{v}");
    assert_eq!(v["delEv"]["newV"], serde_json::Value::Null, "{v}");
    assert_eq!(v["dbsAfterDel"], serde_json::json!([]), "{v}");
}

#[tokio::test]
async fn indexeddb_opstate_export_import_usage_and_warm_reuse() {
    // 1. Write rich IndexedDB data into Page 1, export directly from Rust OpState
    let mut page1 = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://idb-persist.example/a",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page1");

    page1
        .evaluate_async(
            r#"(async () => {
                const req = indexedDB.open('snap_db', 2);
                req.onupgradeneeded = () => {
                    const s = req.result.createObjectStore('items', { keyPath: 'id', autoIncrement: true });
                    s.createIndex('by_code', 'code', { unique: true });
                };
                await new Promise((r) => { req.onsuccess = r; });
                const tx = req.result.transaction('items', 'readwrite');
                tx.objectStore('items').put({ code: 'X1', ts: new Date(1700000000000), raw: new Uint8Array([9, 8, 7]) });
                await new Promise((r) => { tx.oncomplete = r; });
                globalThis.__p1Done = true;
            })()"#,
            Duration::from_secs(5),
        )
        .await
        .expect("write page1");

    let (exported, usage_before) = {
        let op_rc = page1.event_loop().runtime_mut().op_state();
        let op = op_rc.borrow();
        (export_state(&op), estimated_usage_bytes(&op))
    };
    assert!(usage_before > 0, "expected non-zero IDB usage bytes");
    assert_eq!(exported["databases"][0]["name"], "snap_db");

    // 2. Import directly into fresh Page 2 OpState (zero JS eval!) and query via index
    let mut page2 = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        "https://idb-persist.example/b",
        Some(presets::chrome_160_windows()),
    )
    .await
    .expect("create page2");

    {
        let op_rc = page2.event_loop().runtime_mut().op_state();
        let mut op = op_rc.borrow_mut();
        import_state(&mut op, &exported).expect("import into page2 OpState");
    }

    page2
        .evaluate_async(
            r#"(async () => {
                const req = indexedDB.open('snap_db', 2);
                let upgraded = false;
                req.onupgradeneeded = () => { upgraded = true; };
                await new Promise((r) => { req.onsuccess = r; });
                const tx = req.result.transaction('items', 'readonly');
                const hit = await new Promise((r) => {
                    const g = tx.objectStore('items').index('by_code').get('X1');
                    g.onsuccess = () => r(g.result);
                });
                globalThis.__p2Res = JSON.stringify({
                    upgraded,
                    id: hit?.id,
                    ts: hit?.ts instanceof Date ? hit.ts.getTime() : null,
                    raw: hit?.raw instanceof Uint8Array ? Array.from(hit.raw) : null,
                    hookNonEnum: Object.getOwnPropertyDescriptor(globalThis, '__exportIndexedDB')?.enumerable === false,
                });
            })()"#,
            Duration::from_secs(5),
        )
        .await
        .expect("verify page2");

    let p2_raw = page2.evaluate("globalThis.__p2Res || ''").unwrap();
    let p2: serde_json::Value = serde_json::from_str(&p2_raw).expect("valid JSON");
    assert_eq!(p2["upgraded"], false, "{p2}");
    assert_eq!(p2["id"], 1, "{p2}");
    assert_eq!(p2["ts"], 1_700_000_000_000_i64, "{p2}");
    assert_eq!(p2["raw"], serde_json::json!([9, 8, 7]), "{p2}");
    assert_eq!(p2["hookNonEnum"], true, "{p2}");

    // 3. Plain JSON snapshot with duplicate store names preserves JSON values verbatim
    let malformed = serde_json::json!({
        "version": 1,
        "databases": [{
            "name": "dup_db",
            "version": 1,
            "stores": [
                { "name": "s", "keyPath": "id", "autoIncrement": false, "nextKey": 1, "indexes": [], "records": [{ "key": 1, "value": { "id": 1, "v": "keep" } }] },
                { "name": "s", "keyPath": "id", "autoIncrement": false, "nextKey": 1, "indexes": [], "records": [{ "key": 2, "value": { "id": 2, "v": "skip" } }] },
                { "name": "s2", "keyPath": "id", "autoIncrement": false, "nextKey": 1, "indexes": [], "records": [{ "key": 3, "value": { "id": 3, "v": "ok" } }] }
            ]
        }]
    });
    let re_exported = {
        let op_rc = page2.event_loop().runtime_mut().op_state();
        {
            let mut op = op_rc.borrow_mut();
            import_state(&mut op, &malformed).expect("import malformed snapshot");
        }
        let op = op_rc.borrow();
        export_state(&op)
    };
    let stores = re_exported["databases"][0]["stores"].as_array().unwrap();
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0]["records"][0]["value"]["v"], "keep");
    assert_eq!(stores[1]["records"][0]["value"]["v"], "ok");

    // 4. Warm reuse clears OpState IdbState completely
    {
        let rt = page2.event_loop().runtime_mut().inner();
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        webidl::indexeddb::reset_for_reuse(scope);
    }
    let usage_after = {
        let op_rc = page2.event_loop().runtime_mut().op_state();
        let op = op_rc.borrow();
        estimated_usage_bytes(&op)
    };
    assert_eq!(usage_after, 0, "reset_for_reuse must clear IDB usage to 0");
}

#[tokio::test]
async fn indexeddb_child_realm_and_cyclic_gc_reclamation() {
    // 1. Child V8 realm exposes all 11 distinct native IDB constructors + indexedDB
    {
        let mut raw_rt = JsRuntime::new(RuntimeOptions::default());
        let main_ctx = raw_rt.main_context();
        v8::scope_with_context!(scope, raw_rt.v8_isolate(), &main_ctx);
        webidl::install_wave1(scope);
        webidl::install_wave6(scope, false);

        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
        let child_global = v8::Local::new(scope, &child_global_g);

        for name in [
            "IDBFactory",
            "IDBRequest",
            "IDBOpenDBRequest",
            "IDBDatabase",
            "IDBTransaction",
            "IDBObjectStore",
            "IDBIndex",
            "IDBCursor",
            "IDBCursorWithValue",
            "IDBKeyRange",
            "IDBVersionChangeEvent",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let pv = parent_global.get(scope, k.into()).unwrap();
            let cv = child_global.get(scope, k.into()).unwrap();
            assert!(pv.is_function(), "parent {name} must be function");
            assert!(cv.is_function(), "child {name} must be function");
            assert!(
                !pv.strict_equals(cv),
                "child {name} must be distinct from parent"
            );
        }
        let idb_k = v8::String::new(scope, "indexedDB").unwrap();
        let p_idb = parent_global.get(scope, idb_k.into()).unwrap();
        let c_idb = child_global.get(scope, idb_k.into()).unwrap();
        assert!(p_idb.is_object() && c_idb.is_object() && !p_idb.strict_equals(c_idb));
    }

    // 1b. DedicatedWorker exposes native indexedDB + IDBKeyRange & performs real open/put/get
    {
        let mut page = Page::from_html_with_url(
            "<!DOCTYPE html><html><body></body></html>",
            "https://idb-worker.example/index.html",
            Some(presets::chrome_160_windows()),
        )
        .await
        .expect("create worker page");
        page.evaluate_async(
            r#"(() => {
                globalThis.__wIdb = '';
                const src = `
                    (async () => {
                        const req = indexedDB.open('w_db', 1);
                        req.onupgradeneeded = () => req.result.createObjectStore('kv');
                        await new Promise((r) => { req.onsuccess = r; });
                        const db = req.result;
                        const tx = db.transaction('kv', 'readwrite');
                        tx.objectStore('kv').put({ v: 42 }, 'k1');
                        await new Promise((r) => { tx.oncomplete = r; });
                        const g = db.transaction('kv').objectStore('kv').get(IDBKeyRange.only('k1'));
                        await new Promise((r) => { g.onsuccess = r; });
                        self.postMessage({
                            nativeFactory: IDBFactory.toString().includes('[native code]') && indexedDB instanceof IDBFactory,
                            val: g.result?.v,
                        });
                    })();
                `;
                const w = new Worker(URL.createObjectURL(new Blob([src], { type: 'application/javascript' })));
                w.onmessage = (e) => { globalThis.__wIdb = JSON.stringify(e.data); w.terminate(); };
            })()"#,
            Duration::from_secs(5),
        )
        .await
        .expect("run worker idb");
        let mut raw = String::new();
        for _ in 0..40 {
            raw = page.evaluate("globalThis.__wIdb || ''").unwrap_or_default();
            if !raw.is_empty() {
                break;
            }
            let _ = page
                .evaluate_async("void 0", Duration::from_millis(50))
                .await;
        }
        let wv: serde_json::Value = serde_json::from_str(&raw).expect("valid worker IDB JSON");
        assert_eq!(wv["nativeFactory"], true, "{wv}");
        assert_eq!(wv["val"], 42, "{wv}");
    }

    // 2. 100 cyclic IndexedDB request/keyRange/event/handler graphs collect cleanly under V8 GC
    let mut rt = BrowserJsRuntime::with_profile(
        browser_oxide::dom::Dom::new(),
        presets::chrome_160_windows(),
    );
    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const kr = IDBKeyRange.bound([i, 'a'], [i, 'z']);
                const ev = new IDBVersionChangeEvent('upgradeneeded', { oldVersion: i, newVersion: i + 1 });
                const g = { kr, ev };
                g.self = g;
                ev._cycle = g;
            }
        })()"#,
        None,
    )
    .expect("allocate 100 cyclic IDB graphs");

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        scope.low_memory_notification();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "WebIdlStore leaked cyclic IndexedDB wrappers: baseline={baseline}, after_gc={after_gc}"
    );
}
