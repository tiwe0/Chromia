//! Integration tests for `InstanceManager::diagnostics` and
//! `InstanceHandle::diagnostics` under the opt-in `debug` Cargo feature.

use browser_oxide::host::{CreateInstanceRequest, HostError, InstanceManager};
use browser_oxide::stealth::presets;

use crate::mock_proxies::{spawn_mock_json_server, spawn_mock_target_server};

#[tokio::test]
async fn instance_manager_diagnostics_captures_console_errors_fetch_viewport_and_boxes() {
    let api_port = spawn_mock_json_server(200, r#"{"ping":"pong"}"#.to_string()).await;
    let html = format!(
        r#"<!doctype html>
<html>
  <head>
    <title>Debug Bridge Test</title>
    <style>
      #hero {{ width: 400px; height: 120px; display: block; }}
      #card {{ width: 200px; height: 80px; display: block; }}
      #footer {{ width: 300px; height: 40px; display: block; }}
    </style>
  </head>
  <body>
    <div id="hero" class="banner">Hero Banner</div>
    <section id="card" class="info">Card Content</section>
    <footer id="footer">Footer Text</footer>
    <script>
      console.log('boot-log', 42);
      console.warn('boot-warn');
      document.cookie = 'dbg_cookie=1; path=/';
      fetch('http://127.0.0.1:{api_port}/api/ping');
    </script>
    <script>
      throw new Error('boom-from-page');
    </script>
  </body>
</html>"#
    );
    let (target_port, _) = spawn_mock_target_server(None, html).await;
    let target_url = format!("http://127.0.0.1:{target_port}/debug-page");

    let manager = InstanceManager::new(2);

    // Unknown instance returns InstanceNotFound.
    let not_found = manager.diagnostics("does-not-exist", 100).await;
    assert!(
        matches!(not_found, Err(HostError::InstanceNotFound(_))),
        "expected InstanceNotFound, got: {not_found:?}"
    );

    manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("dbg-inst".into()),
            profile: Some(presets::chrome_148_windows()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // Before first navigate, diagnostics must return HostError::NoPage.
    let no_page = manager.diagnostics("dbg-inst", 100).await;
    assert!(
        matches!(no_page, Err(HostError::NoPage)),
        "expected NoPage before navigate, got: {no_page:?}"
    );

    manager
        .navigate("dbg-inst", &target_url, 1)
        .await
        .expect("navigate to debug page");

    // Emit an extra console message from evaluate() to verify history retention.
    manager
        .evaluate("dbg-inst", "console.error('from-eval'); 'ok'")
        .await
        .expect("evaluate console.error");

    let diag = manager
        .diagnostics("dbg-inst", 250)
        .await
        .expect("diagnostics should succeed");

    assert_eq!(diag.url, target_url);
    assert_eq!(diag.title, "Debug Bridge Test");
    assert_eq!(diag.ready_state, "complete");

    assert!(
        diag.console_logs
            .iter()
            .any(|e| e.level == "log" && e.text.contains("boot-log")),
        "missing page-load console.log: {:?}",
        diag.console_logs
    );
    assert!(
        diag.console_logs
            .iter()
            .any(|e| e.level == "warn" && e.text.contains("boot-warn")),
        "missing page-load console.warn: {:?}",
        diag.console_logs
    );
    assert!(
        diag.console_logs
            .iter()
            .any(|e| e.level == "error" && e.text.contains("from-eval")),
        "missing evaluate() console.error: {:?}",
        diag.console_logs
    );

    assert!(
        diag.script_errors
            .iter()
            .any(|e| e.contains("boom-from-page")),
        "missing thrown script error: {:?}",
        diag.script_errors
    );
    assert!(
        diag.fetch_log.iter().any(|f| f.url.contains("/api/ping")),
        "missing fetch_log entry: {:?}",
        diag.fetch_log
    );
    assert!(
        diag.cookie_writes
            .iter()
            .any(|c| c.contains("dbg_cookie=1")),
        "missing cookie write: {:?}",
        diag.cookie_writes
    );

    assert!(diag.dom_stats.element_count >= 5);
    assert_eq!(diag.dom_stats.script_count, 2);
    assert!(diag.dom_stats.html_bytes > 0);
    assert_eq!(diag.viewport.screen_width, 1920);
    assert_eq!(diag.viewport.screen_height, 1080);
    assert!(diag.viewport.inner_width > 0.0);
    assert!(diag.viewport.client_height > 0.0);

    // Verify bounded layout boxes and InstanceHandle direct call.
    assert!(
        !diag.layout_boxes.is_empty(),
        "expected non-empty layout_boxes"
    );
    let handle = manager.get_instance("dbg-inst").await.unwrap();
    let capped = handle.diagnostics(2).await.expect("capped diagnostics");
    assert!(
        capped.layout_boxes.len() <= 2,
        "expected <= 2 boxes, got {}",
        capped.layout_boxes.len()
    );

    manager.destroy_instance("dbg-inst", false).await.unwrap();
}
