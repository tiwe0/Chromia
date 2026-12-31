//! Cross-tab `BroadcastChannel`, `window.open()` + `opener.postMessage()`,
//! `noopener`, `max_tabs` JS enforcement, and unified multi-tab persistence.

use std::time::Duration;

use chromia::host::{ClickOptions, CreateInstanceRequest, CreateTabRequest, InstanceManager};
use chromia::profile_store::{FsProfileStore, PersistedCookie, PersistedState, ProfileConfig};
use chromia::stealth::presets;

use crate::{MockResp, poll_eval_eq, poll_tab_count, spawn_http_server};

/// 3. Cross-tab `BroadcastChannel`, `window.open()` + bidirectional buffered
///    `opener.postMessage()` (`event.source` identity) + `window.close()`,
///    `noopener`, and `max_tabs` enforcement inside JS `window.open()`.
#[tokio::test]
async fn multi_tab_broadcast_channel_window_open_opener_post_message_and_noopener() {
    let (port, srv) = spawn_http_server(|path, _| match path {
        "/opener" => MockResp::html(
            r#"<html><head><title>Opener</title></head><body><button id="open-btn">Open</button><script>
            window.__bcMsgs = [];
            window.__pmReplies = [];
            window.__bc = new BroadcastChannel('sync-bus');
            window.__bc.onmessage = (e) => window.__bcMsgs.push(e.data);
            window.addEventListener('message', (e) => {
                window.__pmReplies.push({
                    data: e.data,
                    origin: e.origin,
                    sameSource: e.source === window.__popup,
                });
            });
            </script></body></html>"#,
        ),
        "/peer" => MockResp::html(
            r#"<html><head><title>Peer</title></head><body><script>
            window.__bcMsgs = [];
            window.__bc = new BroadcastChannel('sync-bus');
            window.__bc.onmessage = (e) => window.__bcMsgs.push(e.data);
            </script></body></html>"#,
        ),
        "/popup" => MockResp::html(
            r#"<html><head><title>Popup</title></head><body><script>
            window.__got = [];
            window.addEventListener('message', (e) => {
                window.__got.push({
                    data: e.data,
                    sameOpener: e.source === window.opener,
                    originMatch: e.origin === window.location.origin,
                });
                if (window.opener) {
                    window.opener.postMessage({ ack: e.data.ping + '-pong' }, e.origin);
                }
            });
            </script></body></html>"#,
        ),
        "/isolated" => MockResp::html(
            r#"<html><head><title>Isolated</title></head><body><script>
            window.__hasOpener = window.opener !== null;
            </script></body></html>"#,
        ),
        _ => MockResp::html("<html><body>ok</body></html>"),
    })
    .await;
    let base = format!("http://127.0.0.1:{port}");

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-msg".into()),
            profile: Some(presets::chrome_148_linux()),
            max_tabs: Some(3),
            ..Default::default()
        })
        .await
        .expect("create instance");

    manager
        .tab_navigate("mt-msg", "tab-1", &format!("{base}/opener"), 1)
        .await
        .expect("nav opener");
    let peer = manager
        .create_tab(
            "mt-msg",
            CreateTabRequest {
                url: Some(format!("{base}/peer")),
                activate: false,
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("create peer");

    // 3a. BroadcastChannel delivery from Tab 1 -> Peer Tab 2 (not back to Tab 1).
    manager
        .tab_evaluate(
            "mt-msg",
            "tab-1",
            "window.__bc.postMessage({ kind: 'hello', n: 42 })",
        )
        .await
        .unwrap();
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-msg",
            &peer.tab_id,
            "JSON.stringify(window.__bcMsgs)",
            r#"[{"kind":"hello","n":42}]"#,
            Duration::from_secs(3),
        )
        .await,
        r#"[{"kind":"hello","n":42}]"#
    );
    assert_eq!(
        manager
            .tab_evaluate("mt-msg", "tab-1", "window.__bcMsgs.length")
            .await
            .unwrap(),
        "0"
    );

    // 3b. window.open('/popup') (after user activation click) + buffered postMessage -> popup replies!
    manager
        .tab_click(
            "mt-msg",
            "tab-1",
            ClickOptions {
                humanize: false,
                ..ClickOptions::new("#open-btn")
            },
        )
        .await
        .unwrap();
    manager
        .tab_evaluate(
            "mt-msg",
            "tab-1",
            "window.__popup = window.open('/popup', '_blank'); window.__popup.postMessage({ ping: 'hi' }, window.location.origin); String(!!window.__popup);",
        )
        .await
        .unwrap();

    assert_eq!(
        poll_tab_count(&manager, "mt-msg", 3, Duration::from_secs(3)).await,
        3
    );

    // 4th tab via window.open MUST fail gracefully (max_tabs = 3) and return null!
    let capped = manager
        .tab_evaluate(
            "mt-msg",
            "tab-1",
            "String(window.open('/isolated', '_blank'))",
        )
        .await
        .unwrap();
    assert_eq!(capped, "null");
    assert_eq!(manager.list_tabs("mt-msg").await.unwrap().len(), 3);

    // Wait for popup reply delivered back to opener with event.source === window.__popup!
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-msg",
            "tab-1",
            "JSON.stringify(window.__pmReplies)",
            &format!(r#"[{{"data":{{"ack":"hi-pong"}},"origin":"{base}","sameSource":true}}]"#),
            Duration::from_secs(5),
        )
        .await,
        format!(r#"[{{"data":{{"ack":"hi-pong"}},"origin":"{base}","sameSource":true}}]"#)
    );

    // Find popup tab ID and verify opener_tab_id + popup-side receipt, then close via JS window.close()!
    let popup_tab = manager
        .list_tabs("mt-msg")
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.opener_tab_id.as_deref() == Some("tab-1"))
        .expect("popup tab registered with opener_tab_id = tab-1");
    assert_eq!(
        manager
            .tab_evaluate("mt-msg", &popup_tab.tab_id, "JSON.stringify(window.__got)")
            .await
            .unwrap(),
        r#"[{"data":{"ping":"hi"},"sameOpener":true,"originMatch":true}]"#
    );

    // Closing popup from inside its own JS must not deadlock and must update popup.closed === true!
    let _ = manager
        .tab_evaluate("mt-msg", &popup_tab.tab_id, "window.close()")
        .await;
    assert_eq!(
        poll_tab_count(&manager, "mt-msg", 2, Duration::from_secs(3)).await,
        2
    );
    assert_eq!(
        manager
            .tab_evaluate("mt-msg", "tab-1", "String(window.__popup.closed)")
            .await
            .unwrap(),
        "true"
    );

    // 3c. noopener returns null while still opening a real tab with window.opener === null!
    manager
        .tab_click(
            "mt-msg",
            "tab-1",
            ClickOptions {
                humanize: false,
                ..ClickOptions::new("#open-btn")
            },
        )
        .await
        .unwrap();
    let noopener_ret = manager
        .tab_evaluate(
            "mt-msg",
            "tab-1",
            "String(window.open('/isolated', '_blank', 'noopener'))",
        )
        .await
        .unwrap();
    assert_eq!(noopener_ret, "null");
    assert_eq!(
        poll_tab_count(&manager, "mt-msg", 3, Duration::from_secs(3)).await,
        3
    );
    let iso_tab = manager
        .list_tabs("mt-msg")
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.tab_id != "tab-1" && t.tab_id != peer.tab_id)
        .expect("noopener tab opened");
    assert!(iso_tab.opener_tab_id.is_none());
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-msg",
            &iso_tab.tab_id,
            "String(window.__hasOpener)",
            "false",
            Duration::from_secs(4),
        )
        .await,
        "false"
    );

    manager.destroy_instance("mt-msg", false).await.unwrap();
    srv.abort();
}

/// 4. Unified multi-tab persistence (`export_state`, `import_state`,
///    `save_state`, `destroy_instance(..., true)`, and `FsProfileStore` reload).
#[tokio::test]
async fn multi_tab_unified_persistence_export_import_and_profile_store_roundtrip() {
    let (port_a, srv_a) = spawn_http_server(|_, _| {
        MockResp::html("<html><head><title>OriginA</title></head><body>A</body></html>")
    })
    .await;
    let (port_b, srv_b) = spawn_http_server(|_, _| {
        MockResp::html("<html><head><title>OriginB</title></head><body>B</body></html>")
    })
    .await;
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");

    let tmp_dir =
        std::env::temp_dir().join(format!("chromia_multi_tab_persist_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open fs store");
    let cfg = ProfileConfig::from_stealth_profile("mt-env-1", presets::chrome_148_linux())
        .with_id("mt-env-1");
    store.create(&cfg).expect("create profile");

    let manager = InstanceManager::with_fs_store(2, store);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-persist-1".into()),
            profile_id: Some("mt-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("launch 1");

    // Tab 1 writes Origin A localStorage + cookie.
    manager
        .tab_navigate("mt-persist-1", "tab-1", &format!("{origin_a}/a"), 1)
        .await
        .unwrap();
    manager
        .tab_evaluate(
            "mt-persist-1",
            "tab-1",
            "localStorage.setItem('a_key', 'from_a'); document.cookie = 'ck_a=va; path=/';",
        )
        .await
        .unwrap();

    // Tab 2 writes Origin B localStorage + IndexedDB.
    let t2 = manager
        .create_tab(
            "mt-persist-1",
            CreateTabRequest {
                url: Some(format!("{origin_b}/b")),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    manager
        .tab_evaluate(
            "mt-persist-1",
            &t2.tab_id,
            r#"(() => {
                localStorage.setItem('b_key', 'from_b');
                window.__idbOk = false;
                const req = indexedDB.open('b_db', 1);
                req.onupgradeneeded = () => req.result.createObjectStore('items', { keyPath: 'id' });
                req.onsuccess = () => {
                    const tx = req.result.transaction('items', 'readwrite');
                    tx.objectStore('items').put({ id: 'x', v: 99 });
                    tx.oncomplete = () => { window.__idbOk = true; };
                };
            })()"#,
        )
        .await
        .unwrap();
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-persist-1",
            &t2.tab_id,
            "String(window.__idbOk)",
            "true",
            Duration::from_secs(3),
        )
        .await,
        "true"
    );

    // Unified export captures BOTH Origin A and Origin B atomically.
    let exported = manager.export_state("mt-persist-1").await.unwrap();
    assert_eq!(
        exported
            .local_storage
            .get(&origin_a)
            .and_then(|m| m.get("a_key"))
            .map(String::as_str),
        Some("from_a")
    );
    assert_eq!(
        exported
            .local_storage
            .get(&origin_b)
            .and_then(|m| m.get("b_key"))
            .map(String::as_str),
        Some("from_b")
    );
    assert!(exported.indexed_db.contains_key(&origin_b));

    // Destroy with persist_state = true -> saved to FsProfileStore.
    manager
        .destroy_instance("mt-persist-1", true)
        .await
        .unwrap();

    // Relaunch fresh instance bound to same profile -> both origins + IDB restored!
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-persist-2".into()),
            profile_id: Some("mt-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("launch 2");

    manager
        .tab_navigate("mt-persist-2", "tab-1", &format!("{origin_a}/a"), 1)
        .await
        .unwrap();
    assert_eq!(
        manager
            .tab_evaluate("mt-persist-2", "tab-1", "localStorage.getItem('a_key')")
            .await
            .unwrap(),
        "from_a"
    );
    assert!(
        manager
            .tab_evaluate("mt-persist-2", "tab-1", "document.cookie")
            .await
            .unwrap()
            .contains("ck_a=va")
    );

    let t2_re = manager
        .create_tab(
            "mt-persist-2",
            CreateTabRequest {
                url: Some(format!("{origin_b}/b")),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        manager
            .tab_evaluate(
                "mt-persist-2",
                &t2_re.tab_id,
                "localStorage.getItem('b_key')"
            )
            .await
            .unwrap(),
        "from_b"
    );
    manager
        .tab_evaluate(
            "mt-persist-2",
            &t2_re.tab_id,
            r#"(() => {
                window.__restored = 'pending';
                const req = indexedDB.open('b_db', 1);
                req.onsuccess = () => {
                    const tx = req.result.transaction('items', 'readonly');
                    const g = tx.objectStore('items').get('x');
                    g.onsuccess = () => { window.__restored = g.result ? String(g.result.v) : 'none'; };
                };
            })()"#,
        )
        .await
        .unwrap();
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-persist-2",
            &t2_re.tab_id,
            "window.__restored",
            "99",
            Duration::from_secs(3),
        )
        .await,
        "99"
    );

    // Live import_state updates cookies + localStorage immediately across open tabs!
    let mut live_import = PersistedState::default();
    live_import.cookies.push(PersistedCookie {
        name: "live_ck".into(),
        value: "injected".into(),
        domain: "127.0.0.1".into(),
        path: "/".into(),
        expires: None,
        secure: false,
        http_only: false,
        host_only: true,
        same_site: None,
    });
    live_import.local_storage.insert(
        origin_a.clone(),
        std::collections::HashMap::from([("imported_k".into(), "imported_v".into())]),
    );
    manager
        .import_state("mt-persist-2", live_import)
        .await
        .unwrap();
    assert_eq!(
        manager
            .tab_evaluate(
                "mt-persist-2",
                "tab-1",
                "localStorage.getItem('imported_k')"
            )
            .await
            .unwrap(),
        "imported_v"
    );
    assert!(
        manager
            .tab_evaluate("mt-persist-2", "tab-1", "document.cookie")
            .await
            .unwrap()
            .contains("live_ck=injected")
    );

    manager
        .destroy_instance("mt-persist-2", false)
        .await
        .unwrap();
    srv_a.abort();
    srv_b.abort();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
