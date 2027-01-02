//! Wave 3 offline integration tests:
//! - Pre-commit navigation timeout/error preserves the previously loaded `Page`
//!   and `TabInfo` metadata (while honoring V8's LIFO isolate drop order when a
//!   subsequent navigation commits).
//! - Post-commit `wait_for_spa` timeout installs and preserves the partially
//!   rendered `Page` for subsequent `evaluate` / `content` / `query_text` /
//!   `snapshot` / `list_tabs` / `diagnostics` calls while returning `HostError::Timeout`.
//! - Host `evaluate_with_options` / `tab_evaluate_with_options` with
//!   `await_promise`, Promise rejection, eval timeout (`HostError::Timeout` +
//!   preserved `Page`), caller-drop cancellation (zero head-of-line blocking),
//!   and shutdown cancellation.
//! - Heartbeat/SSE-tolerant `wait_for_network_idle_ms` and
//!   `network_idle_max_inflight` end-to-end through `InstanceManager`.
//! - Default-enabled V8 158 startup snapshot lookup & zero JS-visible leaks.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use chromia::host::{
    CreateInstanceRequest, CreateTabRequest, HostError, InstanceManager, NavigateOptions,
};
use chromia::page_spa::SpaWaitOptions;
use chromia::stealth::presets::chrome_160_linux;

/// Minimal offline HTTP/1.1 test server with deterministic routes for
/// fast pages, pre-commit hangs, partial SPA shells, SSE streams, and
/// long-lived heartbeat fetches.
struct Wave3TestServer {
    base_url: String,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Wave3TestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(Notify::new());
        let stop_bg = Arc::clone(&stop);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_bg.notified() => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else { break; };
                        let stop_conn = Arc::clone(&stop_bg);
                        tokio::spawn(async move {
                            let mut buf = [0u8; 4096];
                            let Ok(n) = stream.read(&mut buf).await else { return; };
                            if n == 0 {
                                return;
                            }
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");

                            match path {
                                "/page-a" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Page A</title></head><body><div id="marker">alpha</div><script>window.__pageA = 42;</script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/page-b" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Page B</title></head><body><div id="marker">beta</div><script>window.__pageB = 99;</script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/page-c" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Page C</title></head><body><div id="marker">gamma</div></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/hang" => {
                                    // Never send headers: exercises pre-commit navigation timeout.
                                    tokio::select! {
                                        _ = stop_conn.notified() => {}
                                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                                    }
                                }
                                "/partial-spa" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Partial SPA</title></head><body><h1>Partial Shell</h1><div id="rendered"></div><script>document.getElementById('rendered').textContent = 'hydrated-partial'; window.__partialReady = true;</script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/slow-build" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Slow Build</title></head><body><div id="early">committed-before-spin</div><script>window.__early = 77; while (true) {}</script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/eval-host" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Eval Host</title></head><body><div id="box">ready</div></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/tab-two" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Second Tab</title></head><body><div id="t2">tab-two-body</div></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/sse-app" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>SSE App</title></head><body><div id="root"></div><script>
                                        fetch('/sse', { headers: { 'Accept': 'text/event-stream' } }).catch(() => {});
                                        fetch('/api/init').then(r => r.json()).then(d => {
                                            const el = document.createElement('div');
                                            el.id = 'feed';
                                            el.textContent = d.status;
                                            document.getElementById('root').appendChild(el);
                                        });
                                    </script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/sse" => {
                                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\ndata: ping\n\n";
                                    let _ = stream.write_all(headers.as_bytes()).await;
                                    let _ = stream.flush().await;
                                    tokio::select! {
                                        _ = stop_conn.notified() => {}
                                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                                    }
                                }
                                "/heartbeat-app" => {
                                    let body = r#"<!DOCTYPE html><html><head><title>Heartbeat App</title></head><body><div id="root"></div><script>
                                        fetch('/heartbeat-poll').catch(() => {});
                                        fetch('/api/init').then(r => r.json()).then(d => {
                                            const el = document.createElement('div');
                                            el.id = 'feed';
                                            el.textContent = d.status;
                                            document.getElementById('root').appendChild(el);
                                        });
                                    </script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body).await;
                                }
                                "/heartbeat-poll" => {
                                    tokio::select! {
                                        _ = stop_conn.notified() => {}
                                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                                    }
                                }
                                "/api/init" => {
                                    tokio::time::sleep(Duration::from_millis(40)).await;
                                    write_http(&mut stream, "200 OK", "application/json", r#"{"status":"loaded"}"#).await;
                                }
                                _ => {
                                    write_http(&mut stream, "404 Not Found", "text/plain", "not found").await;
                                }
                            }
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

async fn write_http(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

/// Bind an ephemeral port and immediately drop the listener so connecting to it
/// fails deterministically with `ECONNREFUSED`.
async fn closed_localhost_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

fn new_instance_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

#[tokio::test]
async fn pre_commit_nav_timeout_and_error_preserve_prior_page_and_tab_meta() {
    let server = Wave3TestServer::start().await;
    let closed_port = closed_localhost_port().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(new_instance_req("pre-commit-preserve"))
        .await
        .expect("create instance");

    // 1. Load initial Page A.
    let snap_a = mgr
        .navigate("pre-commit-preserve", &server.url("/page-a"), 1)
        .await
        .expect("navigate Page A");
    assert_eq!(snap_a.title, "Page A");
    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "String(window.__pageA)")
            .await
            .unwrap(),
        "42"
    );

    // 2. Pre-commit timeout against `/hang` must return HostError::Timeout
    //    WITHOUT wiping Page A or its TabInfo metadata.
    let hang_err = mgr
        .navigate_with_timeout(
            "pre-commit-preserve",
            &server.url("/hang"),
            1,
            Some(Duration::from_millis(250)),
        )
        .await
        .expect_err("hanging route must time out");
    assert!(
        matches!(hang_err, HostError::Timeout(_)),
        "expected HostError::Timeout, got: {hang_err:?}"
    );

    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "document.title")
            .await
            .expect("Page A must remain live after pre-commit timeout"),
        "Page A"
    );
    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "String(window.__pageA)")
            .await
            .unwrap(),
        "42"
    );
    assert_eq!(
        mgr.query_text("pre-commit-preserve", "#marker")
            .await
            .unwrap()
            .as_deref(),
        Some("alpha")
    );
    let info_after_timeout = mgr.instance_info("pre-commit-preserve").await.unwrap();
    assert_eq!(
        info_after_timeout.current_url.as_deref(),
        Some(server.url("/page-a").as_str())
    );
    let tabs_after_timeout = mgr.list_tabs("pre-commit-preserve").await.unwrap();
    assert_eq!(tabs_after_timeout[0].title.as_deref(), Some("Page A"));
    assert_eq!(
        tabs_after_timeout[0].url.as_deref(),
        Some(server.url("/page-a").as_str())
    );

    // 3. Pre-commit transport error (connection refused) must also preserve Page A.
    let refused_err = mgr
        .navigate(
            "pre-commit-preserve",
            &format!("http://127.0.0.1:{closed_port}/refused"),
            1,
        )
        .await
        .expect_err("refused port must fail");
    assert!(
        matches!(refused_err, HostError::Engine(_)),
        "expected HostError::Engine, got: {refused_err:?}"
    );
    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "document.title")
            .await
            .expect("Page A must remain live after pre-commit transport error"),
        "Page A"
    );

    // 4. Subsequent committing navigation to Page B replaces Page A cleanly
    //    (verifies V8 LIFO isolate drop order via BeforeCommitHook).
    let snap_b = mgr
        .navigate("pre-commit-preserve", &server.url("/page-b"), 1)
        .await
        .expect("navigate Page B");
    assert_eq!(snap_b.title, "Page B");
    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "typeof window.__pageA")
            .await
            .unwrap(),
        "undefined"
    );
    assert_eq!(
        mgr.evaluate("pre-commit-preserve", "String(window.__pageB)")
            .await
            .unwrap(),
        "99"
    );

    mgr.destroy_instance("pre-commit-preserve", false)
        .await
        .unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn post_commit_wait_for_spa_timeout_preserves_partial_page_and_tab_meta() {
    let server = Wave3TestServer::start().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(new_instance_req("partial-preserve"))
        .await
        .expect("create instance");

    // Seed an earlier Page A first so we also test replacing Page A on commit
    // and then timing out during post-commit `wait_for_spa`.
    mgr.navigate("partial-preserve", &server.url("/page-a"), 1)
        .await
        .expect("seed Page A");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#never-appears".to_string()),
        ..Default::default()
    };
    let err = mgr
        .navigate_with_options(
            "partial-preserve",
            &server.url("/partial-spa"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_millis(900)),
                wait: Some(wait),
                ..Default::default()
            },
        )
        .await
        .expect_err("unsatisfied selector must time out");
    assert!(
        matches!(err, HostError::Timeout(_)),
        "expected HostError::Timeout, got: {err:?}"
    );

    // Partial render MUST be installed and inspectable (not NoPage / not Page A).
    assert_eq!(
        mgr.evaluate("partial-preserve", "document.title")
            .await
            .expect("partial page must be inspectable via evaluate"),
        "Partial SPA"
    );
    assert_eq!(
        mgr.evaluate("partial-preserve", "String(window.__partialReady)")
            .await
            .unwrap(),
        "true"
    );
    assert_eq!(
        mgr.query_text("partial-preserve", "#rendered")
            .await
            .unwrap()
            .as_deref(),
        Some("hydrated-partial")
    );
    let html = mgr.content("partial-preserve").await.unwrap();
    assert!(html.contains("hydrated-partial"), "html={html}");

    let snap = mgr.snapshot("partial-preserve").await.unwrap();
    assert_eq!(snap.title, "Partial SPA");
    assert_eq!(snap.url, server.url("/partial-spa"));

    let tabs = mgr.list_tabs("partial-preserve").await.unwrap();
    assert_eq!(tabs[0].title.as_deref(), Some("Partial SPA"));
    assert_eq!(
        tabs[0].url.as_deref(),
        Some(server.url("/partial-spa").as_str())
    );

    #[cfg(feature = "debug")]
    {
        let diag = mgr
            .diagnostics("partial-preserve", 50)
            .await
            .expect("diagnostics must succeed on preserved partial page");
        assert_eq!(diag.url, server.url("/partial-spa"));
    }

    // Navigating onward to Page C after a preserved partial render succeeds cleanly.
    let snap_c = mgr
        .navigate("partial-preserve", &server.url("/page-c"), 1)
        .await
        .expect("navigate Page C");
    assert_eq!(snap_c.title, "Page C");

    mgr.destroy_instance("partial-preserve", false)
        .await
        .unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn host_evaluate_with_options_awaits_promises_timeouts_and_cancellations() {
    let server = Wave3TestServer::start().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(new_instance_req("eval-promises"))
        .await
        .expect("create instance");

    mgr.navigate("eval-promises", &server.url("/eval-host"), 1)
        .await
        .expect("navigate /eval-host");

    // 1. Default evaluate() keeps await_promise = false backward compatibility.
    assert_eq!(
        mgr.evaluate("eval-promises", "(async () => 'unawaited')()")
            .await
            .unwrap(),
        "[object Promise]"
    );

    // 2. Zero timeout rejected cleanly as InvalidConfig.
    let zero_err = mgr
        .evaluate_with_options("eval-promises", "1 + 1", true, Some(Duration::ZERO))
        .await
        .expect_err("zero eval timeout must fail");
    assert!(
        matches!(zero_err, HostError::InvalidConfig(_)),
        "expected InvalidConfig, got: {zero_err:?}"
    );

    // 3. Async IIFE Promise fulfillment via evaluate_with_options.
    let resolved = mgr
        .evaluate_with_options(
            "eval-promises",
            "(async () => { await new Promise(r => setTimeout(r, 35)); return JSON.stringify({ok: true, n: 7}); })()",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("await_promise must resolve async IIFE");
    assert_eq!(resolved, r#"{"ok":true,"n":7}"#);

    // 4. Promise rejection maps to HostError::Engine with rejection reason.
    let rej = mgr
        .evaluate_with_options(
            "eval-promises",
            "new Promise((_, reject) => setTimeout(() => reject(new Error('rejected-from-host')), 20))",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect_err("rejected Promise must return Err");
    assert!(
        matches!(rej, HostError::Engine(ref msg) if msg.contains("rejected-from-host")),
        "expected HostError::Engine with rejection message, got: {rej:?}"
    );

    // 5. Pending Promise timeout maps to HostError::EvaluateTimeout and preserves Page.
    let timed = mgr
        .evaluate_with_options(
            "eval-promises",
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(160)),
        )
        .await
        .expect_err("never-settling Promise must time out");
    assert!(
        matches!(timed, HostError::EvaluateTimeout(_)),
        "expected HostError::EvaluateTimeout, got: {timed:?}"
    );
    assert_eq!(
        mgr.evaluate("eval-promises", "1 + 41")
            .await
            .expect("Page must remain healthy after eval timeout"),
        "42"
    );

    // 6. Dropping the caller future cancels a 30s pending Promise promptly
    //    via `reply.closed()` with zero head-of-line blocking.
    let cancel_t0 = Instant::now();
    let caller_timed = tokio::time::timeout(
        Duration::from_millis(120),
        mgr.evaluate_with_options(
            "eval-promises",
            "new Promise(() => {})",
            true,
            Some(Duration::from_secs(30)),
        ),
    )
    .await;
    assert!(caller_timed.is_err(), "outer caller timeout should fire");

    let follow_up = mgr
        .evaluate("eval-promises", "6 * 7")
        .await
        .expect("follow-up eval must succeed promptly after caller cancel");
    assert_eq!(follow_up, "42");
    assert!(
        cancel_t0.elapsed() < Duration::from_secs(2),
        "caller-drop cancellation head-of-line blocked for {:?}",
        cancel_t0.elapsed()
    );

    // 7. Zero JS-visible globals leaked after repeated Promise awaits & timeouts.
    let leaked = mgr
        .evaluate(
            "eval-promises",
            "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia') || String(k).includes('eval_pending')).length",
        )
        .await
        .unwrap();
    assert_eq!(leaked, "0");

    // 8. `tab_evaluate_with_options` works on a non-active tab and aborts
    //    promptly on `close_tab` (`shutdown.wait()`).
    let tab2 = mgr
        .create_tab(
            "eval-promises",
            CreateTabRequest {
                url: Some(server.url("/tab-two")),
                activate: false,
                ..Default::default()
            },
        )
        .await
        .expect("create second tab");
    let tab2_res = mgr
        .tab_evaluate_with_options(
            "eval-promises",
            &tab2.tab_id,
            "(async () => { await new Promise(r => setTimeout(r, 25)); return document.title; })()",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("tab_evaluate_with_options on background tab");
    assert_eq!(tab2_res, "Second Tab");

    let mgr_bg = mgr.clone();
    let tab2_id = tab2.tab_id.clone();
    let pending_eval = tokio::spawn(async move {
        mgr_bg
            .tab_evaluate_with_options(
                "eval-promises",
                &tab2_id,
                "new Promise(() => {})",
                true,
                Some(Duration::from_secs(30)),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let close_t0 = Instant::now();
    mgr.close_tab("eval-promises", &tab2.tab_id)
        .await
        .expect("close tab during pending Promise await");
    assert!(
        close_t0.elapsed() < Duration::from_secs(2),
        "close_tab blocked behind pending eval for {:?}",
        close_t0.elapsed()
    );
    let bg_res = pending_eval.await.unwrap();
    assert!(
        matches!(bg_res, Err(HostError::Cancelled | HostError::Disconnected)),
        "expected Cancelled/Disconnected on tab close, got: {bg_res:?}"
    );

    mgr.destroy_instance("eval-promises", false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn sse_and_heartbeat_fetches_do_not_deadlock_host_networkidle() {
    let server = Wave3TestServer::start().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(new_instance_req("heartbeat-idle"))
        .await
        .expect("create instance");

    // 1. Permanent SSE (`Accept: text/event-stream`) stream must NOT stall
    //    `wait_for_network_idle_ms` while short `/api/init` completes normally.
    let sse_wait = SpaWaitOptions {
        wait_for_selector: Some("#feed".to_string()),
        wait_for_network_idle_ms: Some(150),
        ..Default::default()
    };
    let t0 = Instant::now();
    let snap = mgr
        .navigate_with_options(
            "heartbeat-idle",
            &server.url("/sse-app"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(sse_wait),
                ..Default::default()
            },
        )
        .await
        .expect("SSE stream must not stall networkidle");
    assert_eq!(snap.title, "SSE App");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "SSE networkidle took unexpectedly long: {:?}",
        t0.elapsed()
    );
    assert_eq!(
        mgr.query_text("heartbeat-idle", "#feed")
            .await
            .unwrap()
            .as_deref(),
        Some("loaded")
    );

    // 2. Permanent non-SSE heartbeat fetch tolerated via `network_idle_max_inflight: Some(1)`.
    let hb_wait = SpaWaitOptions {
        wait_for_selector: Some("#feed".to_string()),
        wait_for_network_idle_ms: Some(150),
        network_idle_max_inflight: Some(1),
        ..Default::default()
    };
    let t1 = Instant::now();
    let snap2 = mgr
        .navigate_with_options(
            "heartbeat-idle",
            &server.url("/heartbeat-app"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(5)),
                wait: Some(hb_wait),
                ..Default::default()
            },
        )
        .await
        .expect("network_idle_max_inflight=1 must tolerate 1 background heartbeat fetch");
    assert_eq!(snap2.title, "Heartbeat App");
    assert!(
        t1.elapsed() < Duration::from_secs(3),
        "heartbeat networkidle took unexpectedly long: {:?}",
        t1.elapsed()
    );
    assert_eq!(
        mgr.query_text("heartbeat-idle", "#feed")
            .await
            .unwrap()
            .as_deref(),
        Some("loaded")
    );

    mgr.destroy_instance("heartbeat-idle", false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn post_commit_build_timeout_preserves_partial_page_for_eval_and_diagnostics() {
    let server = Wave3TestServer::start().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(new_instance_req("build-timeout-preserve"))
        .await
        .expect("create instance");

    // Load Page A first so BeforeCommitHook drops Page A when /slow-build commits.
    mgr.navigate("build-timeout-preserve", &server.url("/page-a"), 1)
        .await
        .expect("seed Page A");

    // Inline script spins past the explicit timeout during build_page (no SpaWaitOptions).
    let err = mgr
        .navigate_with_timeout(
            "build-timeout-preserve",
            &server.url("/slow-build"),
            1,
            Some(Duration::from_millis(700)),
        )
        .await
        .expect_err("build spin must time out");
    assert!(
        matches!(err, HostError::Timeout(_)),
        "expected HostError::Timeout, got: {err:?}"
    );

    // Partial committed /slow-build page MUST be preserved (NOT 409 NoPage).
    assert_eq!(
        mgr.evaluate("build-timeout-preserve", "document.title")
            .await
            .expect("partial build-timeout page must remain inspectable"),
        "Slow Build"
    );
    assert_eq!(
        mgr.evaluate("build-timeout-preserve", "String(window.__early)")
            .await
            .unwrap(),
        "77"
    );
    assert_eq!(
        mgr.query_text("build-timeout-preserve", "#early")
            .await
            .unwrap()
            .as_deref(),
        Some("committed-before-spin")
    );
    let tabs = mgr.list_tabs("build-timeout-preserve").await.unwrap();
    assert_eq!(tabs[0].title.as_deref(), Some("Slow Build"));
    assert_eq!(
        tabs[0].url.as_deref(),
        Some(server.url("/slow-build").as_str())
    );

    #[cfg(feature = "debug")]
    {
        let diag = mgr
            .diagnostics("build-timeout-preserve", 50)
            .await
            .expect("diagnostics must succeed after build-phase timeout");
        assert_eq!(diag.url, server.url("/slow-build"));
    }

    // Navigating onward to Page C succeeds cleanly (V8 LIFO drop order intact).
    let snap_c = mgr
        .navigate("build-timeout-preserve", &server.url("/page-c"), 1)
        .await
        .expect("navigate Page C after build timeout");
    assert_eq!(snap_c.title, "Page C");

    mgr.destroy_instance("build-timeout-preserve", false)
        .await
        .unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn eval_timeout_does_not_poison_subsequent_wait_for_spa() {
    let mut page =
        chromia::Page::from_html("<html><body><div id='base'>ok</div></body></html>", None)
            .await
            .expect("from_html");

    let err = page
        .evaluate_with_options("new Promise(() => {})", true, Duration::from_millis(120))
        .await
        .expect_err("pending Promise must time out");
    assert!(
        chromia::is_eval_timeout_error(&err.to_string()),
        "expected eval timeout error, got: {err}"
    );

    // Schedule an async DOM update and verify wait_for_spa pumps normally
    // (must NOT immediately abort due to stale js_terminated flag).
    page.evaluate(
        "setTimeout(() => { const d = document.createElement('div'); d.id = 'late-ok'; d.textContent = 'after-timeout'; document.body.appendChild(d); }, 40); 'ok'",
    )
    .expect("schedule delayed DOM mutation");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#late-ok".to_string()),
        ..Default::default()
    };
    page.wait_for_spa(&wait, Duration::from_secs(2))
        .await
        .expect("wait_for_spa must succeed after prior eval timeout");
    assert_eq!(page.text_of("#late-ok").as_deref(), Some("after-timeout"));
}

#[test]
fn v8_snapshot_enabled_by_default_and_env_opt_out_works() {
    use chromia::js_runtime::snapshot::should_use_snapshot_with_lookup;

    assert!(should_use_snapshot_with_lookup(|_| None));
    assert!(!should_use_snapshot_with_lookup(|k| {
        (k == "CHROMIA_NO_SNAPSHOT").then(|| "1".to_string())
    }));
    assert!(!should_use_snapshot_with_lookup(|k| {
        (k == "CHROMIA_USE_SNAPSHOT").then(|| "0".to_string())
    }));
    assert!(should_use_snapshot_with_lookup(|k| {
        (k == "CHROMIA_USE_SNAPSHOT").then(|| "1".to_string())
    }));
}
