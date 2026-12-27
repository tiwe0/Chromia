//! Offline hermetic tests for navigation timeouts, client-disconnect future
//! cancellation, and non-blocking `destroy_instance` against a local TCP tarpit
//! server (verifying zero head-of-line blocking on the dedicated V8 OS thread).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use browser_oxide::host::{CreateInstanceRequest, HostError, InstanceManager};
use browser_oxide::profile_store::{FsProfileStore, ProfileConfig};
use browser_oxide::stealth::presets;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

use crate::mock_proxies::spawn_mock_target_server;

/// Spawn a local TCP tarpit server that accepts connections, drains the HTTP
/// request bytes, and then sleeps without ever sending a response (simulating
/// a stalled upstream server or unresponsive CDN).
async fn spawn_tarpit_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_clone = accepted.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            accepted_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                // Hold the socket open silently far longer than test timeouts.
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });

    (port, accepted)
}

#[tokio::test]
async fn navigate_with_timeout_aborts_tarpit_and_avoids_head_of_line_blocking() {
    let (tarpit_port, tarpit_hits) = spawn_tarpit_server().await;
    let fast_html = r#"<!doctype html>
<html>
  <head><title>Fast Recovery</title></head>
  <body><p id="status">Recovered cleanly</p></body>
</html>"#
        .to_string();
    let (fast_port, _) = spawn_mock_target_server(None, fast_html).await;

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("timeout-inst".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Zero timeout must be rejected immediately with InvalidConfig.
    let zero_err = manager
        .navigate_with_timeout(
            "timeout-inst",
            &format!("http://127.0.0.1:{fast_port}/"),
            1,
            Some(Duration::ZERO),
        )
        .await
        .expect_err("zero timeout must fail validation");
    assert!(
        matches!(zero_err, HostError::InvalidConfig(_)),
        "expected InvalidConfig, got: {zero_err:?}"
    );

    // Hit the tarpit with a 400ms timeout: must abort promptly and return Timeout.
    let start = Instant::now();
    let res = manager
        .navigate_with_timeout(
            "timeout-inst",
            &format!("http://127.0.0.1:{tarpit_port}/stall"),
            1,
            Some(Duration::from_millis(400)),
        )
        .await;
    let elapsed = start.elapsed();

    assert!(
        matches!(res, Err(HostError::Timeout(_))),
        "expected HostError::Timeout, got: {res:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "timed-out navigate took too long: {elapsed:?}"
    );
    assert!(tarpit_hits.load(Ordering::SeqCst) >= 1);

    // Immediately navigate the SAME instance to a fast local page — must succeed
    // promptly with zero head-of-line blocking!
    let recovery_start = Instant::now();
    let snap = manager
        .navigate_with_timeout(
            "timeout-inst",
            &format!("http://127.0.0.1:{fast_port}/ok"),
            1,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("fast navigate after timeout must succeed");
    assert_eq!(snap.title, "Fast Recovery");
    assert_eq!(
        manager
            .query_text("timeout-inst", "#status")
            .await
            .unwrap()
            .as_deref(),
        Some("Recovered cleanly")
    );
    assert!(
        recovery_start.elapsed() < Duration::from_secs(5),
        "recovery navigate was head-of-line blocked: {:?}",
        recovery_start.elapsed()
    );

    manager
        .destroy_instance("timeout-inst", false)
        .await
        .unwrap();
}

#[tokio::test]
async fn dropping_pending_navigate_cancels_inflight_tarpit() {
    let (tarpit_port, tarpit_hits) = spawn_tarpit_server().await;
    let fast_html = r#"<!doctype html>
<html>
  <head><title>After Client Disconnect</title></head>
  <body><div id="msg">Still responsive</div></body>
</html>"#
        .to_string();
    let (fast_port, _) = spawn_mock_target_server(None, fast_html).await;

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("disconnect-inst".into()),
            profile: Some(presets::chrome_148_windows()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Start a tarpit navigate WITHOUT an outer timeout, then drop the future
    // after 250ms (simulating an HTTP client disconnecting mid-request).
    let tarpit_url = format!("http://127.0.0.1:{tarpit_port}/hang");
    let timed = tokio::time::timeout(
        Duration::from_millis(250),
        manager.navigate("disconnect-inst", &tarpit_url, 1),
    )
    .await;
    assert!(timed.is_err(), "outer timeout should drop pending navigate");
    assert!(tarpit_hits.load(Ordering::SeqCst) >= 1);

    // Next fast navigate on the SAME instance must proceed immediately rather
    // than blocking behind the dropped tarpit request.
    let recovery_start = Instant::now();
    let snap = manager
        .navigate_with_timeout(
            "disconnect-inst",
            &format!("http://127.0.0.1:{fast_port}/after-drop"),
            1,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("fast navigate after client disconnect must succeed");
    assert_eq!(snap.title, "After Client Disconnect");
    assert!(
        recovery_start.elapsed() < Duration::from_secs(5),
        "dropped navigate head-of-line blocked next request: {:?}",
        recovery_start.elapsed()
    );

    manager
        .destroy_instance("disconnect-inst", false)
        .await
        .unwrap();
}

#[tokio::test]
async fn destroy_instance_cancels_inflight_tarpit_and_persists_prior_state() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "browser_oxide_destroy_tarpit_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open temp FsProfileStore");
    let cfg = ProfileConfig::from_stealth_profile("tarpit-profile", presets::chrome_148_linux())
        .with_id("tarpit-env-1");
    store.create(&cfg).expect("create profile");

    let (tarpit_port, tarpit_hits) = spawn_tarpit_server().await;
    let fast_html = r#"<!doctype html>
<html>
  <head><title>Pre-Tarpit Page</title></head>
  <body><p>Saved state before stall</p></body>
</html>"#
        .to_string();
    let (fast_port, _) =
        spawn_mock_target_server(Some("pre_stall_cookie=keepme".into()), fast_html).await;
    let fast_url = format!("http://127.0.0.1:{fast_port}/page");

    let manager = InstanceManager::with_fs_store(2, store.clone());
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("destroy-inst".into()),
            profile_id: Some("tarpit-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("create bound instance");

    // Populate cookies + localStorage on a fast page first.
    manager
        .navigate("destroy-inst", &fast_url, 1)
        .await
        .unwrap();
    manager
        .evaluate("destroy-inst", "localStorage.setItem('saved', 'yes'); 'ok'")
        .await
        .unwrap();

    // Launch a stalled tarpit navigate in the background.
    let m_nav = manager.clone();
    let tarpit_url = format!("http://127.0.0.1:{tarpit_port}/forever");
    let nav_task =
        tokio::spawn(async move { m_nav.navigate("destroy-inst", &tarpit_url, 1).await });

    // Wait briefly until the tarpit server actually accepts the connection.
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while tarpit_hits.load(Ordering::SeqCst) == 0 && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(tarpit_hits.load(Ordering::SeqCst) >= 1);

    // Destroying the instance with `persist_state = true` must abort the
    // stalled tarpit navigate promptly (<2s), unblock the in-flight navigate
    // task with Cancelled, and persist the pre-stall cookies + localStorage!
    let destroy_start = Instant::now();
    manager
        .destroy_instance("destroy-inst", true)
        .await
        .expect("destroy_instance during tarpit must succeed");
    let destroy_elapsed = destroy_start.elapsed();
    assert!(
        destroy_elapsed < Duration::from_secs(2),
        "destroy_instance hung behind tarpit: {destroy_elapsed:?}"
    );
    assert_eq!(manager.active_count().await, 0);

    let nav_res = nav_task.await.unwrap();
    assert!(
        matches!(nav_res, Err(HostError::Cancelled | HostError::Disconnected)),
        "expected Cancelled/Disconnected for aborted navigate, got: {nav_res:?}"
    );

    // Verify pre-stall cookies and localStorage were persisted to FsProfileStore.
    let saved = store.load_state("tarpit-env-1").expect("load saved state");
    assert!(
        saved
            .cookies
            .iter()
            .any(|c| c.name == "pre_stall_cookie" && c.value == "keepme"),
        "expected pre_stall_cookie in saved state: {:?}",
        saved.cookies
    );
    let origin = format!("http://127.0.0.1:{fast_port}");
    assert_eq!(
        saved
            .local_storage
            .get(&origin)
            .and_then(|m| m.get("saved"))
            .map(String::as_str),
        Some("yes")
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn navigate_with_timeout_aborts_cpu_bound_js_via_v8_deadline() {
    let infinite_js_html = r#"<!doctype html>
<html>
  <head><title>Busy Loop</title></head>
  <body>
    <script>while (true) {}</script>
  </body>
</html>"#
        .to_string();
    let (busy_port, _) = spawn_mock_target_server(None, infinite_js_html).await;

    let fast_html = r#"<!doctype html>
<html>
  <head><title>Post Busy Loop</title></head>
  <body><p id="ok">Ready</p></body>
</html>"#
        .to_string();
    let (fast_port, _) = spawn_mock_target_server(None, fast_html).await;

    let manager = InstanceManager::new(2);
    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("cpu-timeout-inst".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    let start = Instant::now();
    let res = manager
        .navigate_with_timeout(
            "cpu-timeout-inst",
            &format!("http://127.0.0.1:{busy_port}/spin"),
            1,
            Some(Duration::from_millis(450)),
        )
        .await;
    let elapsed = start.elapsed();

    assert!(
        matches!(res, Err(HostError::Timeout(_))),
        "expected HostError::Timeout for infinite JS loop, got: {res:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "CPU-bound JS timeout took too long: {elapsed:?}"
    );

    // Same instance must remain completely healthy after V8 deadline termination.
    let snap = manager
        .navigate_with_timeout(
            "cpu-timeout-inst",
            &format!("http://127.0.0.1:{fast_port}/recover"),
            1,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("fast navigate after CPU-bound timeout must succeed");
    assert_eq!(snap.title, "Post Busy Loop");
    assert_eq!(
        manager
            .query_text("cpu-timeout-inst", "#ok")
            .await
            .unwrap()
            .as_deref(),
        Some("Ready")
    );

    manager
        .destroy_instance("cpu-timeout-inst", false)
        .await
        .unwrap();
}
