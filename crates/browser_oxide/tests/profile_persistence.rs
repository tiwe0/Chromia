//! Offline integration tests for persistent browser profiles (`ProfileConfig`,
//! `FsProfileStore`, `PersistedState`, `ProfileBundle`) and full browser-restart
//! round-tripping of cookies (`Set-Cookie` + `document.cookie`), `localStorage`,
//! and `IndexedDB`.

use browser_oxide::net::HttpClient;
use browser_oxide::profile_store::{
    origin_key, FsProfileStore, PersistedState, ProfileBundle, ProfileConfig,
    ProfileStorageBackend, ProfileStoreError,
};
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "browser_oxide_profile_persist_{label}_{}_{}",
        std::process::id(),
        DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct RecordedRequest {
    path: String,
    cookie_header: Option<String>,
}

/// Spawn a minimal local HTTP/1.1 server that records incoming request paths +
/// `Cookie` headers and serves route-specific HTML / `Set-Cookie` responses.
async fn spawn_test_server(
    routes: HashMap<String, (Vec<String>, String)>,
) -> (String, Arc<Mutex<Vec<RecordedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = recorded.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded_clone.clone();
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 1024];
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
                        break;
                    }
                }
                let req_text = String::from_utf8_lossy(&buf);
                let first_line = req_text.lines().next().unwrap_or("");
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();

                let cookie_header = req_text.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("cookie") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                });

                recorded.lock().unwrap().push(RecordedRequest {
                    path: path.clone(),
                    cookie_header,
                });

                let (set_cookies, body) = routes.get(&path).cloned().unwrap_or_else(|| {
                    (
                        Vec::new(),
                        "<html><body><h1>Not Found</h1></body></html>".to_string(),
                    )
                });

                let mut resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for sc in set_cookies {
                    resp.push_str(&format!("Set-Cookie: {sc}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&body);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    (format!("http://127.0.0.1:{port}"), recorded)
}

#[test]
fn profile_store_crud_and_path_traversal_rejection() {
    let root = temp_dir("crud");
    let store = FsProfileStore::open(&root).unwrap();

    let cfg1 = ProfileConfig::with_derived_seeds("US Chrome", 1001, presets::chrome_148_windows())
        .with_id("env_us_01")
        .with_proxy(Some("socks5://user:pass@127.0.0.1:1080".to_string()))
        .with_auto_calibrate_geo(true)
        .with_notes(Some("Primary US storefront profile".to_string()))
        .with_tags(vec!["us".to_string(), "chrome".to_string()]);

    let cfg2 = ProfileConfig::with_derived_seeds("Mac Chrome", 2002, presets::chrome_148_macos())
        .with_id("env-mac-02");

    let created1 = store.create(&cfg1).unwrap();
    let created2 = store.create(&cfg2).unwrap();
    assert_eq!(created1.id, "env_us_01");
    assert_eq!(created2.id, "env-mac-02");
    assert_eq!(created1.seed, 1001);
    assert!(created1.auto_calibrate_geo);

    // Verify per-profile isolated directory and all 4 JSON files exist on disk.
    let dir1 = root.join("env_us_01");
    assert!(dir1.join("profile.json").exists());
    assert!(dir1.join("cookies.json").exists());
    assert!(dir1.join("local_storage.json").exists());
    assert!(dir1.join("indexed_db.json").exists());

    // Duplicate create is rejected.
    assert!(matches!(
        store.create(&cfg1),
        Err(ProfileStoreError::AlreadyExists(_))
    ));

    // List returns both profiles.
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2);

    // Also exercise trait-object dispatch via `dyn ProfileStorageBackend`.
    let backend: &dyn ProfileStorageBackend = &store;
    assert_eq!(backend.list().unwrap().len(), 2);

    // Update preserves created_at and persists mutations.
    let mut updated_req = store.get("env_us_01").unwrap();
    updated_req.name = "US Chrome Updated".to_string();
    updated_req.tags.push("vip".to_string());
    let updated = store.update(&updated_req).unwrap();
    assert_eq!(updated.name, "US Chrome Updated");
    assert_eq!(updated.created_at, created1.created_at);
    assert_eq!(store.get("env_us_01").unwrap().tags.len(), 3);

    // Path traversal & invalid IDs are rejected everywhere.
    for bad_id in [
        "",
        ".",
        "..",
        "../outside",
        "env_us_01/../env-mac-02",
        "a/b",
        "a\\b",
        "/etc/passwd",
        "-bad",
        "has space",
        "null\0id",
    ] {
        let mut bad_cfg = cfg1.clone();
        bad_cfg.id = bad_id.to_string();
        assert!(
            matches!(
                store.create(&bad_cfg),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "create should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.get(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "get should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.delete(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "delete should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.load_state(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "load_state should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.save_state(bad_id, &PersistedState::default()),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "save_state should reject '{bad_id}'"
        );
    }

    // Invalid fingerprint or proxy is rejected.
    let mut invalid_fp = cfg1.clone().with_id("invalid-fp-01");
    invalid_fp.fingerprint.cpu_cores = 0;
    assert!(matches!(
        store.create(&invalid_fp),
        Err(ProfileStoreError::InvalidFingerprint(_))
    ));

    let invalid_proxy = cfg1
        .clone()
        .with_id("invalid-proxy-01")
        .with_proxy(Some("ftp://proxy.local:21".to_string()));
    assert!(matches!(
        store.create(&invalid_proxy),
        Err(ProfileStoreError::InvalidConfig(_))
    ));

    // Delete removes the directory completely.
    store.delete("env_us_01").unwrap();
    assert!(!dir1.exists());
    assert!(matches!(
        store.get("env_us_01"),
        Err(ProfileStoreError::NotFound(_))
    ));
    assert_eq!(store.list().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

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
        (
            vec![
                "srv_session=tok_srv_1; Path=/".to_string(),
                "secret_http=http_only_val; Path=/; HttpOnly".to_string(),
            ],
            set_html.to_string(),
        ),
    );
    routes.insert("/verify".to_string(), (Vec::new(), verify_html.to_string()));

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
        (
            Vec::new(),
            "<html><body><div id=\"ok\">ready</div></body></html>".to_string(),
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
async fn idb_hooks_do_not_leak_enumerable_window_properties() {
    let mut page = Page::from_html(
        "<html><body></body></html>",
        Some(presets::chrome_148_windows()),
    )
    .await
    .unwrap();

    // Non-enumerable: must NOT appear in Object.keys(window) or for..in.
    let leaked_keys = page
        .evaluate(
            r#"(() => {
                const enumKeys = Object.keys(window);
                const forInKeys = [];
                for (const k in window) forInKeys.push(k);
                const bad = ['__exportIndexedDB', '__importIndexedDB', '_browser_oxide'];
                return JSON.stringify({
                    inObjectKeys: bad.filter((k) => enumKeys.includes(k)),
                    inForIn: bad.filter((k) => forInKeys.includes(k)),
                    hasExport: typeof globalThis.__exportIndexedDB === 'function',
                    hasImport: typeof globalThis.__importIndexedDB === 'function',
                    descEnum: Object.getOwnPropertyDescriptor(globalThis, '__exportIndexedDB')?.enumerable,
                });
            })()"#,
        )
        .unwrap();

    let v: serde_json::Value = serde_json::from_str(&leaked_keys).unwrap();
    assert_eq!(v["inObjectKeys"], serde_json::json!([]));
    assert_eq!(v["inForIn"], serde_json::json!([]));
    assert_eq!(v["hasExport"], true);
    assert_eq!(v["hasImport"], true);
    assert_eq!(v["descEnum"], false);
}

#[tokio::test]
async fn set_cookie_proto_name_does_not_pollute_object_prototype() {
    let mut routes = HashMap::new();
    routes.insert(
        "/".to_string(),
        (
            vec!["__proto__=polluted; Path=/".to_string()],
            "<html><body>ok</body></html>".to_string(),
        ),
    );
    let (base_url, _) = spawn_test_server(routes).await;

    let profile = presets::chrome_148_windows();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let mut page = Page::navigate_with_client(&base_url, profile, client, 1)
        .await
        .unwrap();

    let res = page
        .evaluate(
            r#"JSON.stringify({
                nullProto: Object.getPrototypeOf(globalThis.__jsCookies) === null,
                cookieStr: document.cookie,
                protoClean: ({}).polluted === undefined,
            })"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&res).unwrap();
    assert_eq!(v["nullProto"], true);
    assert_eq!(v["protoClean"], true);
    assert!(
        v["cookieStr"]
            .as_str()
            .unwrap_or("")
            .contains("__proto__=polluted"),
        "expected __proto__ cookie to be stored safely as a data property: {res}"
    );
}
