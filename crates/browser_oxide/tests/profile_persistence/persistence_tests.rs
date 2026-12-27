//! Full browser-restart persistence round-trip tests (cookies, `localStorage`,
//! `IndexedDB`, multi-origin preservation, bundle export/import, nested keyPath
//! `autoIncrement`, and malformed snapshot resilience).

use crate::fixtures::{spawn_test_server, temp_dir, RouteResponse};
use browser_oxide::net::HttpClient;
use browser_oxide::profile_store::{
    origin_key, FsProfileStore, PersistedState, ProfileBundle, ProfileConfig,
};
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use std::collections::HashMap;

#[tokio::test]
async fn full_browser_restart_round_trip_cookies_local_storage_indexeddb() {
    let root = temp_dir("roundtrip");
    let store = FsProfileStore::open(&root).unwrap();

    let set_html = r#"<!DOCTYPE html>
<html>
<head><title>Writer</title></head>
<body>
<div id="status">writing</div>
<script>
    document.cookie = "js_pref=dark_mode; path=/";
    localStorage.setItem("auth_token", "jwt-xyz-789");
    localStorage.setItem("theme", "midnight");

    (async () => {
        const req = indexedDB.open("shop_db", 2);
        req.onupgradeneeded = () => {
            const db = req.result;
            const users = db.createObjectStore("users", { keyPath: "id", autoIncrement: true });
            users.createIndex("by_email", "email", { unique: true });
            db.createObjectStore("kv");
        };
        await new Promise((resolve, reject) => {
            req.onsuccess = resolve;
            req.onerror = reject;
        });
        const db = req.result;
        const tx = db.transaction(["users", "kv"], "readwrite");
        const users = tx.objectStore("users");
        users.put({ id: 1, email: "alice@test.local", name: "Alice" });
        users.put({ email: "bob@test.local", name: "Bob" });
        tx.objectStore("kv").put(
            { note: "persisted", when: new Date(1700000000000), bytes: new Uint8Array([1, 2, 3, 4]) },
            "meta"
        );
        await new Promise((resolve) => { tx.oncomplete = resolve; });
        document.getElementById("status").textContent = "written";
    })();
</script>
</body>
</html>"#;

    let verify_html = r#"<!DOCTYPE html>
<html>
<head><title>Reader</title></head>
<body>
<div id="report">pending</div>
<script>
    (async () => {
        let upgradeFired = false;
        const req = indexedDB.open("shop_db", 2);
        req.onupgradeneeded = () => { upgradeFired = true; };
        await new Promise((resolve, reject) => {
            req.onsuccess = resolve;
            req.onerror = reject;
        });
        const db = req.result;
        const tx = db.transaction(["users", "kv"], "readwrite");
        const txDone = new Promise((resolve) => { tx.oncomplete = resolve; });
        const users = tx.objectStore("users");
        const allBeforeP = new Promise((r) => { const g = users.getAll(); g.onsuccess = () => r(g.result); });
        const byEmailP = new Promise((r) => { const g = users.index("by_email").get("alice@test.local"); g.onsuccess = () => r(g.result); });
        const carolIdP = new Promise((r) => { const p = users.add({ email: "carol@test.local", name: "Carol" }); p.onsuccess = () => r(p.result); });
        const metaP = new Promise((r) => { const g = tx.objectStore("kv").get("meta"); g.onsuccess = () => r(g.result); });
        const [allBefore, byEmail, carolId, meta] = await Promise.all([allBeforeP, byEmailP, carolIdP, metaP]);
        await txDone;

        const summary = {
            cookie: document.cookie,
            auth_token: localStorage.getItem("auth_token"),
            theme: localStorage.getItem("theme"),
            upgradeFired,
            dbVersion: db.version,
            indexNames: [...users.indexNames],
            userCountBefore: allBefore.length,
            bobId: allBefore.find((u) => u.name === "Bob")?.id ?? null,
            byEmailName: byEmail?.name ?? null,
            carolId,
            metaNote: meta?.note ?? null,
            metaDateMs: meta?.when instanceof Date ? meta.when.getTime() : null,
            metaBytes: meta?.bytes instanceof Uint8Array ? Array.from(meta.bytes) : null,
        };
        document.getElementById("report").textContent = JSON.stringify(summary);
    })();
</script>
</body>
</html>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/set".to_string(),
        RouteResponse::html(
            vec![
                "srv_session=tok_srv_1; Path=/".to_string(),
                "secret_http=http_only_val; Path=/; HttpOnly".to_string(),
            ],
            set_html,
        ),
    );
    routes.insert(
        "/verify".to_string(),
        RouteResponse::html(Vec::new(), verify_html),
    );

    let (base_url, recorded) = spawn_test_server(routes).await;
    let origin = origin_key(&base_url).unwrap();

    // Create persisted profile on disk.
    let profile_cfg =
        ProfileConfig::with_derived_seeds("Persistence E2E", 777, presets::chrome_148_windows())
            .with_id("persist-e2e-01");
    store.create(&profile_cfg).unwrap();

    // --- Session 1: navigate, write cookies + localStorage + IndexedDB, save to disk ---
    {
        let client1 = HttpClient::new_isolated(&profile_cfg.fingerprint, None).unwrap();
        let mut page1 = Page::navigate_with_client_and_state(
            &format!("{base_url}/set"),
            profile_cfg.fingerprint.clone(),
            client1.clone(),
            None,
            2,
        )
        .await
        .unwrap();

        assert_eq!(page1.text_of("#status").as_deref(), Some("written"));

        let state = page1.export_persisted_state(&client1).await;
        assert!(
            state.cookies.len() >= 3,
            "expected srv_session, secret_http, js_pref cookies, got: {:?}",
            state.cookies
        );
        assert_eq!(
            state
                .local_storage
                .get(&origin)
                .and_then(|m| m.get("auth_token"))
                .map(String::as_str),
            Some("jwt-xyz-789")
        );
        assert!(state.indexed_db.contains_key(&origin));

        store.save_state(&profile_cfg.id, &state).unwrap();
    }

    // --- Session 2: brand-new V8 isolate + brand-new isolated HttpClient loads from disk ---
    let loaded_state = store.load_state(&profile_cfg.id).unwrap();
    let client2 = HttpClient::new_isolated(&profile_cfg.fingerprint, None).unwrap();
    let mut page2 = Page::navigate_with_client_and_state(
        &format!("{base_url}/verify"),
        profile_cfg.fingerprint.clone(),
        client2.clone(),
        Some(&loaded_state),
        2,
    )
    .await
    .unwrap();

    // 1) Verify the HTTP request to /verify carried ALL three cookies (including HttpOnly).
    {
        let reqs = recorded.lock().unwrap();
        let verify_req = reqs
            .iter()
            .find(|r| r.path == "/verify")
            .expect("expected request to /verify");
        let hdr = verify_req
            .cookie_header
            .as_deref()
            .expect("expected Cookie header on /verify");
        assert!(
            hdr.contains("srv_session=tok_srv_1"),
            "missing srv_session in Cookie header: {hdr}"
        );
        assert!(
            hdr.contains("secret_http=http_only_val"),
            "missing HttpOnly cookie in Cookie header: {hdr}"
        );
        assert!(
            hdr.contains("js_pref=dark_mode"),
            "missing document.cookie in Cookie header: {hdr}"
        );
    }

    // 2) Verify JS-side document.cookie, localStorage, and IndexedDB in Page 2.
    let report_str = page2
        .text_of("#report")
        .expect("expected #report element text");
    let report: serde_json::Value = serde_json::from_str(&report_str)
        .unwrap_or_else(|e| panic!("invalid report JSON '{report_str}': {e}"));

    let js_cookie = report["cookie"].as_str().unwrap_or("");
    assert!(
        js_cookie.contains("srv_session=tok_srv_1"),
        "document.cookie missing srv_session: {js_cookie}"
    );
    assert!(
        js_cookie.contains("js_pref=dark_mode"),
        "document.cookie missing js_pref: {js_cookie}"
    );
    assert!(
        !js_cookie.contains("secret_http"),
        "HttpOnly cookie must NOT leak to document.cookie: {js_cookie}"
    );

    assert_eq!(report["auth_token"], "jwt-xyz-789");
    assert_eq!(report["theme"], "midnight");
    assert_eq!(report["upgradeFired"], false);
    assert_eq!(report["dbVersion"], 2);
    assert_eq!(report["indexNames"], serde_json::json!(["by_email"]));
    assert_eq!(report["userCountBefore"], 2);
    assert_eq!(report["bobId"], 2);
    assert_eq!(report["byEmailName"], "Alice");
    assert_eq!(report["carolId"], 3);
    assert_eq!(report["metaNote"], "persisted");
    assert_eq!(report["metaDateMs"], 1_700_000_000_000_i64);
    assert_eq!(report["metaBytes"], serde_json::json!([1, 2, 3, 4]));

    // 3) Export bundle -> JSON -> import into a fresh store and verify equality.
    let updated_state = page2.export_persisted_state(&client2).await;
    store.save_state(&profile_cfg.id, &updated_state).unwrap();

    let bundle = store.export_bundle(&profile_cfg.id).unwrap();
    let bundle_json = serde_json::to_string_pretty(&bundle).unwrap();
    let decoded_bundle: ProfileBundle = serde_json::from_str(&bundle_json).unwrap();

    let root2 = temp_dir("roundtrip_import");
    let store2 = FsProfileStore::open(&root2).unwrap();
    let imported_cfg = store2.import_bundle(&decoded_bundle, false).unwrap();
    assert_eq!(imported_cfg.id, profile_cfg.id);
    assert_eq!(imported_cfg.seed, profile_cfg.seed);
    assert_eq!(store2.load_state(&profile_cfg.id).unwrap(), updated_state);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[tokio::test]
async fn live_import_persisted_state_and_multi_origin_preservation() {
    let mut routes = HashMap::new();
    routes.insert(
        "/".to_string(),
        RouteResponse::html(
            Vec::new(),
            "<html><body><div id=\"ok\">ready</div></body></html>",
        ),
    );
    let (base_url, _) = spawn_test_server(routes).await;
    let origin = origin_key(&base_url).unwrap();
    let other_origin = "https://other-origin.example".to_string();

    let profile = presets::chrome_148_linux();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let mut page = Page::navigate_with_client(&base_url, profile, client.clone(), 1)
        .await
        .unwrap();

    let mut state = PersistedState::default();
    state.local_storage.insert(
        origin.clone(),
        HashMap::from([("k1".to_string(), "v1".to_string())]),
    );
    state.local_storage.insert(
        other_origin.clone(),
        HashMap::from([("foreign".to_string(), "keep_me".to_string())]),
    );
    state.indexed_db.insert(
        origin.clone(),
        serde_json::json!({
            "version": 1,
            "databases": [{
                "name": "live_db",
                "version": 1,
                "stores": [{
                    "name": "items",
                    "keyPath": "id",
                    "autoIncrement": false,
                    "nextKey": 1,
                    "indexes": [],
                    "records": [{ "key": "a", "value": { "id": "a", "v": 42 } }]
                }]
            }]
        }),
    );

    page.import_persisted_state(&client, &state).await.unwrap();

    assert_eq!(page.evaluate("localStorage.getItem('k1')").unwrap(), "v1");
    assert_eq!(
        page.evaluate("localStorage.getItem('foreign')").unwrap(),
        "null"
    );

    // Mutate current origin's localStorage and verify other_origin survives export.
    page.evaluate("localStorage.setItem('k2', 'v2')").unwrap();
    let exported = page.export_persisted_state(&client).await;
    assert_eq!(
        exported
            .local_storage
            .get(&origin)
            .and_then(|m| m.get("k2"))
            .map(String::as_str),
        Some("v2")
    );
    assert_eq!(
        exported
            .local_storage
            .get(&other_origin)
            .and_then(|m| m.get("foreign"))
            .map(String::as_str),
        Some("keep_me")
    );
    assert!(exported.indexed_db.contains_key(&origin));
}

#[tokio::test]
async fn indexeddb_nested_keypath_autoincrement_and_duplicate_store_resilience() {
    let mut page = Page::from_html(
        r#"<html><body><div id="out">pending</div><script>
            (async () => {
                const req = indexedDB.open("nested_db", 1);
                req.onupgradeneeded = () => {
                    req.result.createObjectStore("docs", { keyPath: "meta.id", autoIncrement: true });
                };
                await new Promise((r) => { req.onsuccess = r; });
                const db = req.result;
                const tx = db.transaction("docs", "readwrite");
                const txDone = new Promise((r) => { tx.oncomplete = r; });
                const docs = tx.objectStore("docs");
                const k1 = new Promise((r) => { const p = docs.put({ meta: { tag: "first" } }); p.onsuccess = () => r(p.result); });
                const k2 = new Promise((r) => { const p = docs.add({ label: "second" }); p.onsuccess = () => r(p.result); });
                const [id1, id2] = await Promise.all([k1, k2]);
                const all = await new Promise((r) => { const g = docs.getAll(); g.onsuccess = () => r(g.result); });
                await txDone;
                document.getElementById("out").textContent = JSON.stringify({ id1, id2, all });
            })();
        </script></body></html>"#,
        Some(presets::chrome_148_windows()),
    )
    .await
    .unwrap();

    let out: serde_json::Value = serde_json::from_str(&page.text_of("#out").unwrap()).unwrap();
    assert_eq!(out["id1"], 1);
    assert_eq!(out["id2"], 2);
    assert_eq!(out["all"][0]["meta"]["id"], 1);
    assert_eq!(out["all"][0]["meta"]["tag"], "first");
    assert_eq!(out["all"][1]["meta"]["id"], 2);
    assert_eq!(out["all"][1]["label"], "second");

    // Malformed snapshot with duplicate store names must not abort import.
    let malformed = serde_json::json!({
        "version": 1,
        "databases": [{
            "name": "dup_db",
            "version": 1,
            "stores": [
                {
                    "name": "items",
                    "keyPath": "id",
                    "autoIncrement": false,
                    "nextKey": 1,
                    "indexes": [],
                    "records": [{ "key": 1, "value": { "id": 1, "v": "first" } }]
                },
                {
                    "name": "items",
                    "keyPath": "id",
                    "autoIncrement": false,
                    "nextKey": 1,
                    "indexes": [],
                    "records": [{ "key": 2, "value": { "id": 2, "v": "dup" } }]
                },
                {
                    "name": "after_dup",
                    "keyPath": "id",
                    "autoIncrement": false,
                    "nextKey": 1,
                    "indexes": [],
                    "records": [{ "key": 9, "value": { "id": 9, "v": "ok" } }]
                }
            ]
        }]
    });
    page.event_loop()
        .runtime_mut()
        .import_indexed_db(&malformed)
        .expect("duplicate store name in snapshot must be skipped, not abort");

    let exported = page.event_loop().runtime_mut().export_indexed_db().unwrap();
    let stores = exported["databases"][0]["stores"].as_array().unwrap();
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0]["name"], "items");
    assert_eq!(stores[0]["records"][0]["value"]["v"], "first");
    assert_eq!(stores[1]["name"], "after_dup");
    assert_eq!(stores[1]["records"][0]["value"]["v"], "ok");
}
