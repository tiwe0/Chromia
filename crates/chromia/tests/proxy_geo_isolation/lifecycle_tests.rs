//! `InstanceManager` concurrency cap, lifecycle, and `FsProfileStore`
//! persistence (including `import_state` and `localStorage.clear()`) tests.

use chromia::host::{CreateInstanceRequest, HostError, InstanceManager};
use chromia::profile_store::{FsProfileStore, PersistedCookie, PersistedState, ProfileConfig};
use chromia::stealth::presets;

use crate::mock_proxies::spawn_mock_target_server;

#[tokio::test]
async fn instance_manager_lifecycle_max_limit_and_profile_state_persistence() {
    let tmp_dir =
        std::env::temp_dir().join(format!("chromia_inst_mgr_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open temp FsProfileStore");

    let cfg = ProfileConfig::from_stealth_profile("work-profile", presets::chrome_148_macos())
        .with_id("work-env-1");
    store.create(&cfg).expect("create profile in store");

    let html = r#"<!doctype html>
<html>
  <head><title>Lifecycle Page</title></head>
  <body>
    <p id="banner">Hello Lifecycle</p>
  </body>
</html>"#
        .to_string();
    let (target_port, reqs) = spawn_mock_target_server(Some("auth_tok=tok_v1".into()), html).await;
    let target_url = format!("http://127.0.0.1:{target_port}/app");

    // Enforce max_instances = 2.
    let manager = InstanceManager::with_fs_store(2, store.clone());

    let info1 = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("create bound instance 1");
    assert_eq!(info1.profile_id.as_deref(), Some("work-env-1"));

    let _info2 = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("ephemeral-2".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create ephemeral instance 2");

    // 3rd concurrent instance must be rejected by max_instances=2.
    let err = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("overflow-3".into()),
            profile: Some(presets::chrome_148_windows()),
            ..Default::default()
        })
        .await
        .expect_err("3rd instance must hit MaxInstancesReached");
    assert!(
        matches!(err, HostError::MaxInstancesReached(2)),
        "expected MaxInstancesReached(2), got: {err:?}"
    );

    assert_eq!(manager.list_instances().await.len(), 2);

    // Navigate instance 1, verify content / query_text / evaluate, write localStorage.
    let snap = manager
        .navigate("env-1", &target_url, 1)
        .await
        .expect("navigate env-1");
    assert_eq!(snap.title, "Lifecycle Page");
    assert_eq!(
        manager
            .query_text("env-1", "#banner")
            .await
            .unwrap()
            .as_deref(),
        Some("Hello Lifecycle")
    );
    assert!(
        manager
            .content("env-1")
            .await
            .unwrap()
            .contains("Hello Lifecycle")
    );

    manager
        .evaluate("env-1", "localStorage.setItem('theme', 'dark-mode'); 'ok'")
        .await
        .unwrap();

    // Ephemeral instance cannot call save_state (not bound to a profile).
    let save_err = manager.save_state("ephemeral-2").await.unwrap_err();
    assert!(matches!(save_err, HostError::NoProfileBound));

    // Export and save state explicitly, then destroy with persist_state=true.
    let exported = manager.export_state("env-1").await.unwrap();
    assert!(
        exported
            .cookies
            .iter()
            .any(|c| c.name == "auth_tok" && c.value == "tok_v1"),
        "exported cookies should contain auth_tok: {:?}",
        exported.cookies
    );
    manager.save_state("env-1").await.unwrap();
    manager.destroy_instance("env-1", true).await.unwrap();
    assert_eq!(manager.active_count().await, 1);

    // Freed concurrency slot allows launching a fresh instance bound to the
    // SAME profile; verify persisted cookies + localStorage automatically restore!
    let _relaunch = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1-reborn".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("relaunch bound profile in freed slot");

    let _ = manager
        .navigate("env-1-reborn", &target_url, 1)
        .await
        .expect("navigate reborn instance");

    let restored_theme = manager
        .evaluate("env-1-reborn", "localStorage.getItem('theme')")
        .await
        .unwrap();
    assert_eq!(restored_theme, "dark-mode");

    // Verify the second HTTP request carried the restored `auth_tok=tok_v1` cookie.
    let all_reqs = reqs.lock().unwrap().clone();
    assert!(all_reqs.len() >= 2);
    let second_cookie = all_reqs[1]
        .headers
        .get("cookie")
        .cloned()
        .unwrap_or_default();
    assert!(
        second_cookie.contains("auth_tok=tok_v1"),
        "reborn instance should send persisted cookie on request, got: {second_cookie:?}"
    );

    // Test import_state on a running instance.
    let mut custom_state = PersistedState::default();
    custom_state.cookies.push(PersistedCookie {
        name: "imported_flag".into(),
        value: "yes".into(),
        domain: "127.0.0.1".into(),
        path: "/".into(),
        expires: None,
        secure: false,
        http_only: false,
        same_site: None,
        host_only: true,
    });
    manager
        .import_state("env-1-reborn", custom_state)
        .await
        .expect("import_state should succeed");
    let after_import = manager.export_state("env-1-reborn").await.unwrap();
    assert!(
        after_import
            .cookies
            .iter()
            .any(|c| c.name == "imported_flag" && c.value == "yes")
    );
    // Verify import_state kept the current origin's localStorage intact.
    assert_eq!(
        manager
            .evaluate("env-1-reborn", "localStorage.getItem('theme')")
            .await
            .unwrap(),
        "dark-mode"
    );

    // Verify localStorage.clear() persists cleanly across export, destroy, and
    // relaunch without resurrecting cleared entries from cached_state.
    manager
        .evaluate("env-1-reborn", "localStorage.clear(); 'cleared'")
        .await
        .unwrap();
    let after_clear = manager.export_state("env-1-reborn").await.unwrap();
    assert!(
        after_clear.local_storage.is_empty(),
        "cleared origin must not linger in exported local_storage: {:?}",
        after_clear.local_storage
    );
    manager
        .destroy_instance("env-1-reborn", true)
        .await
        .unwrap();

    let _after_clear_reborn = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1-cleared".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("relaunch cleared profile");
    let _ = manager
        .navigate("env-1-cleared", &target_url, 1)
        .await
        .expect("navigate cleared instance");
    let cleared_val = manager
        .evaluate("env-1-cleared", "String(localStorage.getItem('theme'))")
        .await
        .unwrap();
    assert_eq!(
        cleared_val, "null",
        "cleared localStorage key must not resurrect after destroy & relaunch"
    );

    assert_eq!(manager.destroy_all(false).await, 2);
    assert_eq!(manager.active_count().await, 0);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn concurrent_duplicate_profile_id_launch_is_rejected_and_tracked_in_flight() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let tmp_dir =
        std::env::temp_dir().join(format!("chromia_dup_profile_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open temp FsProfileStore");
    let cfg = ProfileConfig::from_stealth_profile("exclusive-env", presets::chrome_148_linux())
        .with_id("exclusive-profile-1");
    store.create(&cfg).expect("create profile");

    // Slow mock GeoIP server so the first create_instance stays in-flight long
    // enough to exercise the pending_profiles reservation window.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let geo_port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = Vec::with_capacity(1024);
            let mut tmp = [0u8; 512];
            while req_buf.len() < 4096 {
                let Ok(n) = sock.read(&mut tmp).await else {
                    break;
                };
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&tmp[..n]);
                if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            let body = r#"{"ip":"203.0.113.55","country_code":"US","timezone":"America/New_York"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let manager = InstanceManager::with_fs_store(4, store).with_default_geo_probe(
        chromia::net::geo_probe::GeoProbeConfig::single(format!("http://127.0.0.1:{geo_port}/geo")),
    );
    assert!(!manager.is_profile_in_use("exclusive-profile-1").await);

    let req_a = CreateInstanceRequest {
        instance_id: Some("dup-a".into()),
        profile_id: Some("exclusive-profile-1".into()),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };
    let req_b = CreateInstanceRequest {
        instance_id: Some("dup-b".into()),
        profile_id: Some("exclusive-profile-1".into()),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };

    let m_a = manager.clone();
    let m_b = manager.clone();
    let handle_a = tokio::spawn(async move { m_a.create_instance(req_a).await });
    // Let task A enter the in-flight geo probe before launching task B and
    // probing is_profile_in_use.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        manager.is_profile_in_use("exclusive-profile-1").await,
        "in-flight launching profile must be reported as in use"
    );

    let res_b = m_b.create_instance(req_b).await;
    assert!(
        matches!(res_b, Err(HostError::ProfileInUse(ref id)) if id == "exclusive-profile-1"),
        "concurrent second launch of same profile_id must return ProfileInUse, got: {res_b:?}"
    );

    let info_a = handle_a
        .await
        .unwrap()
        .expect("first launch should succeed");
    assert_eq!(info_a.instance_id, "dup-a");
    assert!(manager.is_profile_in_use("exclusive-profile-1").await);

    // Failed navigation after a previous navigation must clear stale info fields.
    let err = manager
        .navigate("dup-a", "http://127.0.0.1:1/unreachable", 1)
        .await;
    assert!(err.is_err());
    let after_fail = manager.instance_info("dup-a").await.unwrap();
    assert!(after_fail.current_url.is_none());
    assert!(after_fail.verdict.is_none());

    // Importing an empty IndexedDB snapshot must remove that origin rather than
    // storing a dangling empty record.
    let mut empty_idb = PersistedState::default();
    empty_idb.indexed_db.insert(
        "http://example.invalid".into(),
        serde_json::json!({ "version": 1, "databases": [] }),
    );
    manager.import_state("dup-a", empty_idb).await.unwrap();
    let st = manager.export_state("dup-a").await.unwrap();
    assert!(
        !st.indexed_db.contains_key("http://example.invalid"),
        "empty IDB snapshot should not linger in state: {:?}",
        st.indexed_db
    );

    manager.destroy_instance("dup-a", false).await.unwrap();
    assert!(
        !manager.is_profile_in_use("exclusive-profile-1").await,
        "destroyed profile must no longer be in use"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
