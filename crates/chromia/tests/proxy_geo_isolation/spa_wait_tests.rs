//! Offline hermetic integration tests for [`SpaWaitOptions`] wired through
//! [`InstanceManager::navigate_with_options`] and [`InstanceHandle::navigate_with_options`]:
//! - Waiting for delayed async fetch + DOM hydration (`wait_for_selector`,
//!   `wait_for_function`, `wait_for_network_idle_ms`)
//! - Input validation for invalid wait options (`HostError::InvalidConfig`)
//! - Timeout enforcement when an explicit selector never appears
//!   (`HostError::Timeout`, zero head-of-line blocking)
//! - Clean cancellation of an active SPA wait phase on client disconnect
//!   (dropped future) and on `destroy_instance(_, true)` with prior state persistence.

use std::time::{Duration, Instant};

use chromia::host::{
    CreateInstanceRequest, HostError, InstanceManager, NavigateOptions, SpaWaitOptions,
};
use chromia::profile_store::{FsProfileStore, ProfileConfig};
use chromia::stealth::presets;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::mock_proxies::spawn_mock_target_server;

/// Spawn a local HTTP/1.1 SPA fixture server:
/// - `/spa`: returns a thin HTML shell that asynchronously fetches `/api/data`
///   after 180 ms and mounts `<section id="hydrated-ok">Hydrated OK</section>`,
///   setting `window.__spaReady = true`.
/// - `/api/data`: sleeps 120 ms before returning JSON `{"badge":"Hydrated OK"}`.
async fn spawn_delayed_spa_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 512];
                while let Ok(n) = sock.read(&mut tmp).await {
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let path = head
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");

                let (content_type, body) = if path == "/api/data" {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    ("application/json", r#"{"badge":"Hydrated OK"}"#.to_string())
                } else {
                    let html = r#"<!doctype html>
<html>
  <head><title>Delayed SPA</title></head>
  <body>
    <div id="app">Loading shell...</div>
    <script>
      window.__spaReady = false;
      setTimeout(() => {
        fetch('/api/data')
          .then((r) => r.json())
          .then((data) => {
            const el = document.createElement('section');
            el.id = 'hydrated-ok';
            el.textContent = data.badge;
            document.getElementById('app').appendChild(el);
            window.__spaReady = true;
          });
      }, 180);
    </script>
  </body>
</html>"#
                        .to_string();
                    ("text/html; charset=utf-8", html)
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: {content_type}\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    port
}

#[tokio::test]
async fn navigate_with_options_waits_for_delayed_hydration_and_validates_inputs() {
    let spa_port = spawn_delayed_spa_server().await;
    let spa_url = format!("http://127.0.0.1:{spa_port}/spa");

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("spa-hydrate-inst".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Validate empty/whitespace selector, empty function, and zero network idle.
    let bad_selector = manager
        .navigate_with_options(
            "spa-hydrate-inst",
            &spa_url,
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(SpaWaitOptions {
                    wait_for_selector: Some("   ".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect_err("whitespace-only selector must fail validation");
    assert!(
        matches!(bad_selector, HostError::InvalidConfig(_)),
        "expected InvalidConfig, got: {bad_selector:?}"
    );

    let bad_fn = manager
        .navigate_with_options(
            "spa-hydrate-inst",
            &spa_url,
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(SpaWaitOptions {
                    wait_for_function: Some("".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect_err("empty wait_for_function must fail validation");
    assert!(
        matches!(bad_fn, HostError::InvalidConfig(_)),
        "expected InvalidConfig, got: {bad_fn:?}"
    );

    let bad_idle = manager
        .navigate_with_options(
            "spa-hydrate-inst",
            &spa_url,
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(SpaWaitOptions {
                    wait_for_network_idle_ms: Some(0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect_err("zero network idle must fail validation");
    assert!(
        matches!(bad_idle, HostError::InvalidConfig(_)),
        "expected InvalidConfig, got: {bad_idle:?}"
    );

    // Wait for delayed setTimeout + async fetch + DOM mount + network idle.
    let snap = manager
        .navigate_with_options(
            "spa-hydrate-inst",
            &spa_url,
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(SpaWaitOptions {
                    wait_for_selector: Some("#hydrated-ok".into()),
                    wait_for_function: Some("window.__spaReady === true".into()),
                    wait_for_network_idle_ms: Some(150),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect("navigate_with_options must wait for delayed SPA hydration");

    assert_eq!(snap.title, "Delayed SPA");
    assert!(
        snap.html.contains("hydrated-ok") && snap.text.contains("Hydrated OK"),
        "expected hydrated content in snapshot, got html={}, text={}",
        snap.html,
        snap.text
    );
    assert_eq!(
        manager
            .query_text("spa-hydrate-inst", "#hydrated-ok")
            .await
            .unwrap()
            .as_deref(),
        Some("Hydrated OK")
    );

    // Default (empty) SpaWaitOptions via InstanceHandle directly must be a no-op.
    let handle = manager
        .get_instance("spa-hydrate-inst")
        .await
        .expect("instance handle");
    let noop_snap = handle
        .navigate_with_options(
            &spa_url,
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(SpaWaitOptions::default()),
                ..Default::default()
            },
        )
        .await
        .expect("empty SpaWaitOptions must succeed as no-op");
    assert_eq!(noop_snap.title, "Delayed SPA");

    manager
        .destroy_instance("spa-hydrate-inst", false)
        .await
        .unwrap();
}

#[tokio::test]
async fn navigate_with_options_unmatched_selector_times_out_without_hol_blocking() {
    let static_html = r#"<!doctype html>
<html>
  <head><title>Static Shell</title></head>
  <body><div id="only-shell">No target element here</div></body>
</html>"#
        .to_string();
    let (static_port, _) = spawn_mock_target_server(None, static_html).await;

    let fast_html = r#"<!doctype html>
<html>
  <head><title>Fast After SPA Timeout</title></head>
  <body><p id="ready">Recovered</p></body>
</html>"#
        .to_string();
    let (fast_port, _) = spawn_mock_target_server(None, fast_html).await;

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("spa-timeout-inst".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Selector `#never-appears` never mounts; must time out cleanly within budget.
    let start = Instant::now();
    let res = manager
        .navigate_with_options(
            "spa-timeout-inst",
            &format!("http://127.0.0.1:{static_port}/shell"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_millis(450)),
                wait: Some(SpaWaitOptions {
                    wait_for_selector: Some("#never-appears".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await;
    let elapsed = start.elapsed();

    assert!(
        matches!(res, Err(HostError::Timeout(_))),
        "expected HostError::Timeout for unmatched selector, got: {res:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "SPA wait timeout took too long: {elapsed:?}"
    );

    // Immediately navigate the SAME instance to a fast page — zero HOL blocking!
    let recovery_start = Instant::now();
    let snap = manager
        .navigate_with_options(
            "spa-timeout-inst",
            &format!("http://127.0.0.1:{fast_port}/recover"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                ..Default::default()
            },
        )
        .await
        .expect("fast navigate after SPA wait timeout must succeed");
    assert_eq!(snap.title, "Fast After SPA Timeout");
    assert_eq!(
        manager
            .query_text("spa-timeout-inst", "#ready")
            .await
            .unwrap()
            .as_deref(),
        Some("Recovered")
    );
    assert!(
        recovery_start.elapsed() < Duration::from_secs(5),
        "subsequent navigate was head-of-line blocked: {:?}",
        recovery_start.elapsed()
    );

    manager
        .destroy_instance("spa-timeout-inst", false)
        .await
        .unwrap();
}

#[tokio::test]
async fn navigate_with_options_cancels_spa_wait_on_client_drop_and_destroy_instance() {
    let tmp_dir =
        std::env::temp_dir().join(format!("chromia_spa_cancel_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open temp FsProfileStore");
    let cfg =
        ProfileConfig::from_stealth_profile("spa-cancel-profile", presets::chrome_148_linux())
            .with_id("spa-cancel-env-1");
    store.create(&cfg).expect("create profile");

    let shell_html = r#"<!doctype html>
<html>
  <head><title>Wait Cancel Shell</title></head>
  <body><p id="ok">Shell ready</p></body>
</html>"#
        .to_string();
    let (shell_port, _) =
        spawn_mock_target_server(Some("spa_cookie=keepme".into()), shell_html).await;
    let shell_url = format!("http://127.0.0.1:{shell_port}/shell");

    let manager = InstanceManager::with_fs_store(2, store.clone());
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("spa-cancel-inst".into()),
            profile_id: Some("spa-cancel-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("create bound instance");

    // 1. Seed cookies + localStorage on an initial fast navigation.
    manager
        .navigate("spa-cancel-inst", &shell_url, 1)
        .await
        .unwrap();
    manager
        .evaluate(
            "spa-cancel-inst",
            "localStorage.setItem('spa_saved', 'yes'); 'ok'",
        )
        .await
        .unwrap();

    // 2. Drop a pending SPA-wait navigate (timeout = None -> 15s default wait)
    //    after 250ms to verify client disconnect aborts the active SPA wait loop.
    let dropped = tokio::time::timeout(
        Duration::from_millis(250),
        manager.navigate_with_options(
            "spa-cancel-inst",
            &shell_url,
            NavigateOptions {
                max_iterations: 1,
                wait: Some(SpaWaitOptions {
                    wait_for_selector: Some("#never-mounts".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
    )
    .await;
    assert!(
        dropped.is_err(),
        "outer timeout should drop SPA wait future"
    );

    // Subsequent fast navigate must not wait for the 15s default SPA wait budget!
    let after_drop_start = Instant::now();
    let snap = manager
        .navigate_with_timeout(
            "spa-cancel-inst",
            &shell_url,
            1,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("fast navigate after dropped SPA wait must succeed");
    assert_eq!(snap.title, "Wait Cancel Shell");
    assert!(
        after_drop_start.elapsed() < Duration::from_secs(3),
        "dropped SPA wait head-of-line blocked next navigate: {:?}",
        after_drop_start.elapsed()
    );

    // 3. Start another SPA-wait navigate (no outer timeout -> 15s default wait)
    //    in the background, let it enter `wait_for_spa`, and call
    //    `destroy_instance(_, true)` — must cancel promptly and persist state!
    let m_nav = manager.clone();
    let url_bg = shell_url.clone();
    let nav_task = tokio::spawn(async move {
        m_nav
            .navigate_with_options(
                "spa-cancel-inst",
                &url_bg,
                NavigateOptions {
                    max_iterations: 1,
                    wait: Some(SpaWaitOptions {
                        wait_for_selector: Some("#never-mounts-destroy".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(250)).await;

    // Measure how quickly `destroy_instance` aborts the in-flight 15 s SPA wait
    // loop independently of `FsProfileStore`'s trailing `fsync` on disk.
    let destroy_start = Instant::now();
    let (destroy_res, (nav_res, cancel_elapsed)) =
        tokio::join!(manager.destroy_instance("spa-cancel-inst", true), async {
            let res = nav_task.await.unwrap();
            (res, destroy_start.elapsed())
        });
    destroy_res.expect("destroy_instance during SPA wait must succeed");
    assert!(
        cancel_elapsed < Duration::from_secs(3),
        "destroy_instance did not abort SPA wait loop promptly: {cancel_elapsed:?}"
    );
    assert_eq!(manager.active_count().await, 0);

    assert!(
        matches!(nav_res, Err(HostError::Cancelled | HostError::Disconnected)),
        "expected Cancelled/Disconnected for aborted SPA wait, got: {nav_res:?}"
    );

    let saved = store
        .load_state("spa-cancel-env-1")
        .expect("load saved state");
    assert!(
        saved
            .cookies
            .iter()
            .any(|c| c.name == "spa_cookie" && c.value == "keepme"),
        "expected spa_cookie in saved state: {:?}",
        saved.cookies
    );
    let origin = format!("http://127.0.0.1:{shell_port}");
    assert_eq!(
        saved
            .local_storage
            .get(&origin)
            .and_then(|m| m.get("spa_saved"))
            .map(String::as_str),
        Some("yes")
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
