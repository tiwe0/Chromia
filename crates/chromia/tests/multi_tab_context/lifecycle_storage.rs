//! Tab lifecycle, active-tab routing, `max_tabs`, shared cookies, live
//! cross-tab `localStorage` + `StorageEvent`, per-tab `sessionStorage`
//! isolation, and live shared `IndexedDB`.

use std::time::Duration;

use chromia::host::{CreateInstanceRequest, CreateTabRequest, HostError, InstanceManager};
use chromia::stealth::presets;

use crate::{MockResp, poll_eval_eq, spawn_http_server};

/// 1. Multi-tab lifecycle, active-tab routing, `max_tabs`, `TabNotFound`,
///    and backward-compatible auto-recreate when all tabs are closed.
#[tokio::test]
async fn multi_tab_lifecycle_active_tab_routing_max_tabs_and_close_semantics() {
    let (port, srv) = spawn_http_server(|path, _| match path {
        "/p1" => MockResp::html(
            "<html><head><title>Page One</title></head><body><h1>One</h1></body></html>",
        ),
        "/p2" => MockResp::html(
            "<html><head><title>Page Two</title></head><body><h1>Two</h1></body></html>",
        ),
        "/p3" => MockResp::html(
            "<html><head><title>Page Three</title></head><body><h1>Three</h1></body></html>",
        ),
        _ => MockResp {
            status: 404,
            set_cookie: None,
            html: "not found".into(),
        },
    })
    .await;
    let base = format!("http://127.0.0.1:{port}");

    let manager = InstanceManager::new(2);

    // Reject max_tabs = 0 cleanly.
    let bad = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("bad-tabs".into()),
            profile: Some(presets::chrome_148_linux()),
            max_tabs: Some(0),
            ..Default::default()
        })
        .await;
    assert!(matches!(bad, Err(HostError::InvalidConfig(_))));

    let info = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-life".into()),
            profile: Some(presets::chrome_148_linux()),
            max_tabs: Some(3),
            ..Default::default()
        })
        .await
        .expect("create instance");
    assert_eq!(info.tab_count, 1);
    assert_eq!(info.active_tab_id.as_deref(), Some("tab-1"));

    // Legacy navigate routes to active tab ("tab-1").
    let snap1 = manager
        .navigate("mt-life", &format!("{base}/p1"), 1)
        .await
        .expect("nav p1");
    assert_eq!(snap1.title, "Page One");
    assert_eq!(
        manager
            .query_text("mt-life", "h1")
            .await
            .unwrap()
            .as_deref(),
        Some("One")
    );

    // Create tab 2 (activated by default) and tab 3 (background).
    let t2 = manager
        .create_tab(
            "mt-life",
            CreateTabRequest {
                url: Some(format!("{base}/p2")),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("create tab 2");
    assert!(t2.active);
    assert_eq!(t2.title.as_deref(), Some("Page Two"));

    let t3 = manager
        .create_tab(
            "mt-life",
            CreateTabRequest {
                url: Some(format!("{base}/p3")),
                activate: false,
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("create tab 3");
    assert!(!t3.active);
    assert_eq!(t3.title.as_deref(), Some("Page Three"));

    let tabs = manager.list_tabs("mt-life").await.unwrap();
    assert_eq!(tabs.len(), 3);
    assert_eq!(
        manager
            .instance_info("mt-life")
            .await
            .unwrap()
            .active_tab_id
            .as_deref(),
        Some(t2.tab_id.as_str())
    );

    // 4th tab exceeds max_tabs=3 -> TooManyTabs(3).
    let over = manager
        .create_tab("mt-life", CreateTabRequest::default())
        .await;
    assert!(matches!(over, Err(HostError::TooManyTabs(3))));

    // Unknown tab -> TabNotFound.
    assert!(matches!(
        manager.tab_info("mt-life", "tab-999").await,
        Err(HostError::TabNotFound(_))
    ));

    // Per-tab snapshot, content, query_text, evaluate, and activate_tab.
    let s3 = manager.tab_snapshot("mt-life", &t3.tab_id).await.unwrap();
    assert_eq!(s3.title, "Page Three");
    assert!(
        manager
            .tab_content("mt-life", &t3.tab_id)
            .await
            .unwrap()
            .contains("Three")
    );
    assert_eq!(
        manager
            .tab_query_text("mt-life", &t3.tab_id, "h1")
            .await
            .unwrap()
            .as_deref(),
        Some("Three")
    );
    #[cfg(feature = "debug")]
    {
        let diag = manager
            .tab_diagnostics("mt-life", &t3.tab_id, 64)
            .await
            .unwrap();
        assert_eq!(diag.url, format!("{base}/p3"));
    }

    let act3 = manager.activate_tab("mt-life", &t3.tab_id).await.unwrap();
    assert!(act3.active);
    assert_eq!(
        manager.evaluate("mt-life", "document.title").await.unwrap(),
        "Page Three"
    );

    // Close tab 3 -> slot freed -> new tab succeeds.
    manager.close_tab("mt-life", &t3.tab_id).await.unwrap();
    assert_eq!(manager.list_tabs("mt-life").await.unwrap().len(), 2);
    let _t4 = manager
        .create_tab("mt-life", CreateTabRequest::default())
        .await
        .expect("slot freed after close");
    assert_eq!(manager.list_tabs("mt-life").await.unwrap().len(), 3);

    // Close ALL tabs, then verify legacy navigate auto-recreates a tab.
    for t in manager.list_tabs("mt-life").await.unwrap() {
        manager.close_tab("mt-life", &t.tab_id).await.unwrap();
    }
    assert!(manager.list_tabs("mt-life").await.unwrap().is_empty());
    assert!(matches!(
        manager.evaluate("mt-life", "1+1").await,
        Err(HostError::NoPage)
    ));
    let recreated = manager
        .navigate("mt-life", &format!("{base}/p1"), 1)
        .await
        .expect("auto-recreate active tab on navigate");
    assert_eq!(recreated.title, "Page One");
    assert_eq!(manager.list_tabs("mt-life").await.unwrap().len(), 1);

    manager.destroy_instance("mt-life", false).await.unwrap();
    srv.abort();
}

/// 2. Live cross-tab cookies, `localStorage` + `StorageEvent`, per-tab
///    `sessionStorage` isolation, cross-origin isolation, and shared `IndexedDB`.
#[tokio::test]
async fn multi_tab_shared_cookies_local_storage_events_session_isolation_and_idb() {
    let (port_a, srv_a) = spawn_http_server(|path, cookie_hdr| match path {
        "/set-cookie" => MockResp::html_with_cookie(
            "<html><head><title>A1</title></head><body><script>\
             window.__storageEvents = [];\
             window.addEventListener('storage', (e) => {\
               window.__storageEvents.push(e.key + ':' + e.oldValue + '->' + e.newValue);\
             });\
             </script></body></html>",
            "sid=shared_abc; Path=/",
        ),
        "/echo-cookie" => MockResp::html(format!(
            "<html><head><title>A2</title></head><body>\
             <div id='ck'>{cookie_hdr}</div>\
             <script>\
             window.__storageEvents = [];\
             window.addEventListener('storage', (e) => {{\
               window.__storageEvents.push(e.key + ':' + e.oldValue + '->' + e.newValue);\
             }});\
             </script></body></html>"
        )),
        _ => MockResp::html("<html><body>ok</body></html>"),
    })
    .await;

    let (port_b, srv_b) = spawn_http_server(|_, _| {
        MockResp::html(
            "<html><head><title>OriginB</title></head><body><script>\
             window.__storageEvents = [];\
             window.addEventListener('storage', (e) => window.__storageEvents.push(e.key));\
             </script></body></html>",
        )
    })
    .await;

    let base_a = format!("http://127.0.0.1:{port_a}");
    let base_b = format!("http://127.0.0.1:{port_b}");

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-store".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Tab 1 receives Set-Cookie: sid=shared_abc.
    manager
        .tab_navigate("mt-store", "tab-1", &format!("{base_a}/set-cookie"), 1)
        .await
        .expect("tab1 nav");

    // Tab 2 on same origin immediately sends Cookie: sid=shared_abc in HTTP request!
    let t2 = manager
        .create_tab(
            "mt-store",
            CreateTabRequest {
                url: Some(format!("{base_a}/echo-cookie")),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("tab2 create");
    assert_eq!(
        manager
            .tab_query_text("mt-store", &t2.tab_id, "#ck")
            .await
            .unwrap()
            .as_deref(),
        Some("sid=shared_abc")
    );

    // JS document.cookie write in Tab 1 is visible live in Tab 2!
    manager
        .tab_evaluate(
            "mt-store",
            "tab-1",
            "document.cookie = 'js_flag=yes; path=/'",
        )
        .await
        .unwrap();
    let t2_cookie = manager
        .tab_evaluate("mt-store", &t2.tab_id, "document.cookie")
        .await
        .unwrap();
    assert!(
        t2_cookie.contains("js_flag=yes") && t2_cookie.contains("sid=shared_abc"),
        "tab 2 document.cookie: {t2_cookie}"
    );

    // Tab 3 on Origin B (different port).
    let t3 = manager
        .create_tab(
            "mt-store",
            CreateTabRequest {
                url: Some(format!("{base_b}/other")),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("tab3 create");

    // localStorage mutation in Tab 1 -> live read + StorageEvent in Tab 2,
    // NO StorageEvent in Tab 1 (mutator) or Tab 3 (different origin)!
    manager
        .tab_evaluate(
            "mt-store",
            "tab-1",
            "localStorage.setItem('theme', 'dark'); sessionStorage.setItem('tab_only', 't1');",
        )
        .await
        .unwrap();

    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-store",
            &t2.tab_id,
            "JSON.stringify([localStorage.getItem('theme'), sessionStorage.getItem('tab_only'), window.__storageEvents])",
            r#"["dark",null,["theme:null->dark"]]"#,
            Duration::from_secs(3),
        )
        .await,
        r#"["dark",null,["theme:null->dark"]]"#
    );
    assert_eq!(
        manager
            .tab_evaluate("mt-store", "tab-1", "window.__storageEvents.length")
            .await
            .unwrap(),
        "0"
    );
    assert_eq!(
        manager
            .tab_evaluate(
                "mt-store",
                &t3.tab_id,
                "JSON.stringify([localStorage.getItem('theme'), window.__storageEvents.length])",
            )
            .await
            .unwrap(),
        "[null,0]"
    );

    // Shared IndexedDB: Tab 1 writes a record; Tab 2 opens the same DB and reads it live!
    manager
        .tab_evaluate(
            "mt-store",
            "tab-1",
            r#"(() => {
                window.__idbWritten = false;
                const req = indexedDB.open('shared_db', 1);
                req.onupgradeneeded = () => {
                    req.result.createObjectStore('kv', { keyPath: 'id' });
                };
                req.onsuccess = () => {
                    const tx = req.result.transaction('kv', 'readwrite');
                    tx.objectStore('kv').put({ id: 'k1', val: 'from-tab-1' });
                    tx.oncomplete = () => { window.__idbWritten = true; };
                };
            })()"#,
        )
        .await
        .unwrap();
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-store",
            "tab-1",
            "String(window.__idbWritten)",
            "true",
            Duration::from_secs(3),
        )
        .await,
        "true"
    );

    manager
        .tab_evaluate(
            "mt-store",
            &t2.tab_id,
            r#"(() => {
                window.__idbRead = 'pending';
                const req = indexedDB.open('shared_db', 1);
                req.onsuccess = () => {
                    const tx = req.result.transaction('kv', 'readonly');
                    const getReq = tx.objectStore('kv').get('k1');
                    getReq.onsuccess = () => {
                        window.__idbRead = getReq.result ? getReq.result.val : 'missing';
                    };
                };
            })()"#,
        )
        .await
        .unwrap();
    assert_eq!(
        poll_eval_eq(
            &manager,
            "mt-store",
            &t2.tab_id,
            "window.__idbRead",
            "from-tab-1",
            Duration::from_secs(3),
        )
        .await,
        "from-tab-1"
    );

    manager.destroy_instance("mt-store", false).await.unwrap();
    srv_a.abort();
    srv_b.abort();
}

/// Regression for `#737` P0 #1: concurrent `ensure_active_tab` under
/// `max_tabs = 1` never triggers spurious `TooManyTabs(1)` or duplicate tab
/// threads, and dropping an in-flight `create_tab(url)` rolls back the tab
/// slot cleanly so subsequent `create_tab` calls succeed immediately.
#[tokio::test]
async fn concurrent_ensure_active_tab_and_create_tab_cancel_rollback() {
    let (ok_port, ok_srv) = spawn_http_server(|_, _| {
        MockResp::html("<html><head><title>Fast</title></head><body>ok</body></html>")
    })
    .await;
    let fast_url = format!("http://127.0.0.1:{ok_port}/fast");

    // Tarpit server accepts TCP connections and holds them open without replying.
    let tarpit_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind tarpit");
    let tarpit_port = tarpit_listener.local_addr().expect("tarpit addr").port();
    let tarpit_srv = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = tarpit_listener.accept().await {
            held.push(stream);
        }
    });
    let tarpit_url = format!("http://127.0.0.1:{tarpit_port}/hang");

    let manager = InstanceManager::new(2);

    // Part A: concurrent navigate() after closing all tabs with max_tabs = 1.
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-race-1".into()),
            profile: Some(presets::chrome_148_linux()),
            max_tabs: Some(1),
            ..Default::default()
        })
        .await
        .expect("create max_tabs=1 instance");
    manager.close_tab("mt-race-1", "tab-1").await.unwrap();
    assert!(manager.list_tabs("mt-race-1").await.unwrap().is_empty());

    let (r1, r2) = tokio::join!(
        manager.navigate("mt-race-1", &fast_url, 1),
        manager.navigate("mt-race-1", &fast_url, 1),
    );
    assert!(
        r1.is_ok() && r2.is_ok(),
        "both concurrent navigates must share single auto-created tab: r1={r1:?}, r2={r2:?}"
    );
    assert_eq!(manager.list_tabs("mt-race-1").await.unwrap().len(), 1);
    manager.destroy_instance("mt-race-1", false).await.unwrap();

    // Part B: cancelling an in-flight create_tab(tarpit_url) rolls back the slot cleanly.
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("mt-cancel-1".into()),
            profile: Some(presets::chrome_148_linux()),
            max_tabs: Some(2),
            ..Default::default()
        })
        .await
        .expect("create max_tabs=2 instance");

    let m_cancel = manager.clone();
    let pending_create = tokio::spawn(async move {
        m_cancel
            .create_tab(
                "mt-cancel-1",
                CreateTabRequest {
                    url: Some(tarpit_url),
                    max_iterations: Some(1),
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    pending_create.abort();
    let _ = pending_create.await;

    // Rolled-back tab must be gone and the 2nd slot must be immediately usable.
    assert_eq!(manager.list_tabs("mt-cancel-1").await.unwrap().len(), 1);
    let fresh = manager
        .create_tab(
            "mt-cancel-1",
            CreateTabRequest {
                url: Some(fast_url),
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("slot freed after cancelled create_tab");
    assert_eq!(fresh.title.as_deref(), Some("Fast"));
    assert_eq!(manager.list_tabs("mt-cancel-1").await.unwrap().len(), 2);

    manager
        .destroy_instance("mt-cancel-1", false)
        .await
        .unwrap();
    ok_srv.abort();
    tarpit_srv.abort();
}
