//! Regression suite for the 4 polish sprint fixes:
//! 1. `Page::text_content()` strips `<style>`, `<script>`, `<noscript>`,
//!    `<template>`, `hidden` attributes, and inline `display: none` while
//!    retaining JS-mutated visible DOM text.
//! 2. `HostError::EvaluateTimeout` is distinct from `HostError::Timeout`.
//! 3. Minimal static pages (e.g. `example.com`-style `<h1>` + `<p>`) receive
//!    `ChallengeVerdict::Pass`, while empty unhydrated SPA shells keep
//!    `ThinShell` / `RenderIncomplete`.
//! 4. Navigation & evaluation timeout error messages contain `"timed out"`
//!    exactly once (no double-nesting), and production navigation emits zero
//!    ungated `[navigate]` / `[V8DeadlineWatcher]` lines on stderr.

use chromia::host::{
    CreateInstanceRequest, HostError, InstanceManager, NavigateOptions, SpaWaitOptions,
};
use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{ChallengeVerdict, Page};
use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_polish_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind polish server");
    let addr = listener.local_addr().expect("local addr");

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                if path == "/tarpit" {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    return;
                }

                let (status, ct, body) = match path {
                    "/example-static" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head>
  <title>Example Domain</title>
  <style>
    body { background: #eee; font-family: sans-serif; }
    svg { display: block; width: 100%; }
  </style>
</head>
<body>
  <main>
    <h1>Example Domain</h1>
    <p>This domain is for use in documentation examples without needing permission.</p>
    <p id="dyn"></p>
    <div hidden>hidden-attr-secret</div>
    <span style="display: none !important">inline-display-none-secret</span>
  </main>
  <noscript>noscript-fallback-hidden</noscript>
  <template><p>template-subtree-secret</p></template>
  <script>
    document.getElementById('dyn').textContent = 'Dynamically added prose.';
  </script>
</body>
</html>"#,
                    ),
                    "/spa-shell" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html>
<head><title>App</title></head>
<body>
  <div id="root"></div>
  <noscript>You need to enable JavaScript to run this app.</noscript>
  <script src="/missing-bundle.js"></script>
</body>
</html>"#,
                    ),
                    "/missing-bundle.js" => ("404 Not Found", "text/plain", "not found"),
                    _ => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        "<!doctype html><html><head><title>OK</title></head><body><h1>Hello</h1><p>World paragraph text.</p></body></html>",
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, handle)
}

#[tokio::test]
async fn text_content_strips_non_visible_tags_and_preserves_js_mutations() {
    let (addr, srv) = spawn_polish_server().await;
    let profile = presets::chrome_160_macos();
    let client = HttpClient::new(&profile).expect("http client");
    let mut page = Page::navigate_with_client_state_and_budget(
        &format!("http://{addr}/example-static"),
        profile,
        client,
        None,
        3,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("navigate example-static");

    let text = page.text_content();
    assert!(
        text.contains("Example Domain"),
        "expected visible heading in text_content: {text:?}"
    );
    assert!(
        text.contains("This domain is for use in documentation examples"),
        "expected visible paragraph in text_content: {text:?}"
    );
    assert!(
        text.contains("Dynamically added prose."),
        "expected JS-mutated text in text_content: {text:?}"
    );

    for forbidden in [
        "svg { display: block",
        "background: #eee",
        "getElementById",
        "noscript-fallback-hidden",
        "template-subtree-secret",
        "hidden-attr-secret",
        "inline-display-none-secret",
    ] {
        assert!(
            !text.contains(forbidden),
            "text_content leaked hidden/non-visible content '{forbidden}': {text:?}"
        );
    }

    srv.abort();
}

#[tokio::test]
async fn verdict_passes_minimal_static_page_and_flags_unhydrated_spa_shell() {
    let (addr, srv) = spawn_polish_server().await;

    // 1. Minimal valid static page (`example.com`-like) -> Pass
    let profile_a = presets::chrome_160_windows();
    let client_a = HttpClient::new(&profile_a).expect("client a");
    let mut static_page = Page::navigate_with_client_state_and_budget(
        &format!("http://{addr}/example-static"),
        profile_a,
        client_a,
        None,
        3,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("navigate static page");
    assert_eq!(
        static_page.challenge_verdict(),
        ChallengeVerdict::Pass,
        "minimal static page with real heading + prose must receive Pass verdict"
    );

    // 2. Unhydrated empty SPA mount shell (`#root` + `<noscript>` + missing bundle) -> NOT Pass
    let profile_b = presets::chrome_160_windows();
    let client_b = HttpClient::new(&profile_b).expect("client b");
    let mut spa_page = Page::navigate_with_client_state_and_budget(
        &format!("http://{addr}/spa-shell"),
        profile_b,
        client_b,
        None,
        3,
        Some(Duration::from_secs(10)),
    )
    .await
    .expect("navigate spa-shell");
    let spa_verdict = spa_page.challenge_verdict();
    assert!(
        matches!(
            spa_verdict,
            ChallengeVerdict::ThinShell | ChallengeVerdict::RenderIncomplete
        ),
        "empty unhydrated SPA shell must remain ThinShell/RenderIncomplete, got {spa_verdict:?}"
    );

    srv.abort();
}

#[tokio::test]
async fn timeout_messages_avoid_double_nesting_and_separate_eval_timeout() {
    let (addr, srv) = spawn_polish_server().await;
    let mgr = InstanceManager::new(4);
    let inst = mgr
        .create_instance(CreateInstanceRequest {
            profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    // 1. Pre-commit tarpit timeout -> HostError::Timeout with single "timed out" phrase
    let pre_err = mgr
        .navigate_with_options(
            &inst.instance_id,
            &format!("http://{addr}/tarpit"),
            NavigateOptions {
                max_iterations: 3,
                timeout: Some(Duration::from_millis(350)),
                ..Default::default()
            },
        )
        .await
        .expect_err("pre-commit tarpit should time out");
    match pre_err {
        HostError::Timeout(ref msg) => {
            assert_eq!(
                msg.matches("timed out").count(),
                1,
                "pre-commit timeout message must not double-nest: {msg}"
            );
        }
        other => panic!("expected HostError::Timeout, got {other:?}"),
    }

    // 2. Post-commit wait_for_spa timeout -> HostError::Timeout with single "timed out" phrase
    let post_err = mgr
        .navigate_with_options(
            &inst.instance_id,
            &format!("http://{addr}/example-static"),
            NavigateOptions {
                max_iterations: 3,
                timeout: Some(Duration::from_millis(900)),
                wait: Some(SpaWaitOptions {
                    wait_for_selector: Some("#never-exists".to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect_err("post-commit selector wait should time out");
    match post_err {
        HostError::Timeout(ref msg) => {
            assert_eq!(
                msg.matches("timed out").count(),
                1,
                "post-commit timeout message must not double-nest: {msg}"
            );
        }
        other => panic!("expected HostError::Timeout, got {other:?}"),
    }

    // 3. Evaluate timeout -> distinct HostError::EvaluateTimeout with single "timed out" phrase
    let eval_err = mgr
        .evaluate_with_options(
            &inst.instance_id,
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(200)),
        )
        .await
        .expect_err("pending Promise should time out");
    match eval_err {
        HostError::EvaluateTimeout(ref msg) => {
            assert_eq!(
                msg.matches("timed out").count(),
                1,
                "eval timeout message must not double-nest: {msg}"
            );
        }
        other => panic!("expected HostError::EvaluateTimeout, got {other:?}"),
    }

    mgr.destroy_instance(&inst.instance_id, false)
        .await
        .expect("destroy instance");
    srv.abort();
}

#[test]
fn production_navigation_emits_zero_ungated_stderr_diagnostics() {
    let exe = std::env::current_exe().expect("current test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "stderr_probe_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_remove("CHROMIA_DEBUG_NAV")
        .env_remove("CHROMIA_TRACE_NAV")
        .env_remove("CHROMIA_EVENT_LOOP_PROFILE")
        .output()
        .expect("run stderr probe subprocess");

    assert!(
        output.status.success(),
        "stderr probe child failed: status={:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    for noisy in [
        "[navigate]",
        "[V8DeadlineWatcher]",
        "[snapshot]",
        "[page]",
        "[h2]",
        "[iframe]",
    ] {
        assert!(
            !stderr.contains(noisy),
            "production navigation emitted ungated '{noisy}' to stderr: {stderr:?}"
        );
    }
}

#[tokio::test]
#[ignore = "invoked as a subprocess by production_navigation_emits_zero_ungated_stderr_diagnostics"]
async fn stderr_probe_child() {
    let (addr, srv) = spawn_polish_server().await;
    let mgr = InstanceManager::new(2);
    let inst = mgr
        .create_instance(CreateInstanceRequest {
            profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        })
        .await
        .expect("create instance");

    let snap = mgr
        .navigate(
            &inst.instance_id,
            &format!("http://{addr}/example-static"),
            3,
        )
        .await
        .expect("navigate static page");
    assert_eq!(snap.verdict, "pass");

    // Also exercise a short evaluate timeout to ensure V8DeadlineWatcher stays quiet on stderr.
    let _ = mgr
        .evaluate_with_options(
            &inst.instance_id,
            "while (true) {}",
            false,
            Some(Duration::from_millis(120)),
        )
        .await;

    let _ = mgr.destroy_instance(&inst.instance_id, false).await;
    srv.abort();
}
