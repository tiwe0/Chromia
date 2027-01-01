//! Regression tests ensuring `InstanceHandle::evaluate` / `evaluate_json`
//! never sleep through `CROSS_TAB_PUMP_BUDGET` (50 ms) or `V8DeadlineWatcher`
//! polling (20 ms) when a page has an active in-flight `fetch()`, while still
//! flushing synchronous microtasks and cross-tab `BroadcastChannel` /
//! `StorageEvent` deliveries cleanly.

use std::time::{Duration, Instant};

use chromia::host::{CreateInstanceRequest, CreateTabRequest, InstanceManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Longer than any of these tests: the page has a request in flight all the time.
const SLOW: Duration = Duration::from_secs(30);

/// How often each call is measured.
const TRIES: usize = 5;

/// The time of the fastest of [`TRIES`] calls. A busy machine slows some of them down, a sleep
/// in the way of an answer all of them.
async fn fastest(mut call: impl AsyncFnMut()) -> Duration {
    let mut shortest = Duration::MAX;
    for _ in 0..TRIES {
        let started = Instant::now();
        call().await;
        shortest = shortest.min(started.elapsed());
    }
    shortest
}

async fn spawn_slow_fetch_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (ct, body) = if path.starts_with("/slow") {
                    tokio::time::sleep(SLOW).await;
                    ("application/json", r#"{"slow":true}"#)
                } else {
                    (
                        "text/html; charset=utf-8",
                        r#"<!DOCTYPE html><html><head><title>RPC Latency</title></head><body>
                        <div id="box" style="width:120px;height:24px;"></div>
                        <script>
                            window.__bc = [];
                            window.__st = [];
                            window.__ch = new BroadcastChannel('rpc-sync');
                            window.__ch.onmessage = (e) => {
                                window.__bc.push(String(e.data));
                                Promise.resolve().then(() => { window.__bcMicro = String(e.data); });
                            };
                            window.addEventListener('storage', (e) => {
                                window.__st.push(e.key + '=' + e.newValue);
                            });
                        </script></body></html>"#,
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn evaluate_and_evaluate_json_skip_50ms_sleep_with_inflight_slow_fetch_and_flush_microtasks()
{
    let (base, server) = spawn_slow_fetch_server().await;
    let mgr = InstanceManager::new(2);
    let info = mgr
        .create_instance(CreateInstanceRequest {
            max_tabs: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();
    let handle = mgr.get_instance(&info.instance_id).await.unwrap();

    handle.navigate(&format!("{base}/page"), 2).await.unwrap();

    // Start a slow background fetch so `run_event_loop()` stays `Pending`.
    let started = handle
        .evaluate("window.__slowDone = false; fetch('/slow').then(() => { window.__slowDone = true; }); 'started'")
        .await
        .unwrap();
    assert_eq!(started, "started");

    // 1. Sync `evaluate_json` (no timeout): must not sleep 50 ms.
    let probe_js = r#"(() => {
        const d = document.createElement('div');
        d.style.height = '1px';
        document.body.appendChild(d);
        const h = d.getBoundingClientRect().height;
        d.remove();
        return { h };
    })()"#;
    let d1 = fastest(async || {
        let v1 = handle.evaluate_json(probe_js).await.unwrap();
        assert_eq!(v1["h"].as_f64(), Some(1.0));
    })
    .await;
    assert!(
        d1 < Duration::from_millis(20),
        "evaluate_json with inflight fetch must return < 20ms, took {d1:?}"
    );

    // 2. `evaluate_json_with_options` with explicit timeout (exercises V8DeadlineWatcher + flush).
    let d2 = fastest(async || {
        let v2 = handle
            .evaluate_json_with_options(probe_js, false, Some(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(v2["h"].as_f64(), Some(1.0));
    })
    .await;
    assert!(
        d2 < Duration::from_millis(20),
        "evaluate_json_with_options(timeout=5s) must return < 20ms, took {d2:?}"
    );

    // 3. `evaluate` with microtask must flush `Promise.resolve().then(...)` and return < 20 ms.
    let d3 = fastest(async || {
        let v3 = handle
            .evaluate("Promise.resolve().then(() => { window.__micro = 42; }); 'queued'")
            .await
            .unwrap();
        assert_eq!(v3, "queued");
    })
    .await;
    assert!(
        d3 < Duration::from_millis(20),
        "evaluate with inflight fetch must return < 20ms, took {d3:?}"
    );
    let micro = handle.evaluate("String(window.__micro)").await.unwrap();
    assert_eq!(
        micro, "42",
        "microtask must flush immediately after evaluate"
    );

    // 4. Five consecutive `evaluate_json_with_options` calls must stay well under 50 ms total
    // (old code: 5 x (50ms pump + 20ms watcher) ~= 350ms!).
    let d_batch = fastest(async || {
        for i in 0..5 {
            let out = handle
                .evaluate_json_with_options(
                    &format!("({{ i: {i}, slow: window.__slowDone }})"),
                    false,
                    Some(Duration::from_secs(5)),
                )
                .await
                .unwrap();
            assert_eq!(out["i"], serde_json::json!(i));
            assert_eq!(out["slow"], false, "the request must still be in flight");
        }
    })
    .await;
    assert!(
        d_batch < Duration::from_millis(50),
        "5 consecutive evaluate_json_with_options calls must take < 50ms total, took {d_batch:?}"
    );

    let _ = mgr.destroy_instance(&info.instance_id, false).await;
    server.abort();
}

#[tokio::test]
async fn cross_tab_broadcast_channel_and_storage_event_deliver_with_inflight_slow_fetch() {
    let (base, server) = spawn_slow_fetch_server().await;
    let mgr = InstanceManager::new(2);
    let info = mgr
        .create_instance(CreateInstanceRequest {
            max_tabs: Some(4),
            ..Default::default()
        })
        .await
        .unwrap();
    let handle = mgr.get_instance(&info.instance_id).await.unwrap();

    handle
        .tab_navigate("tab-1", &format!("{base}/page"), 2)
        .await
        .unwrap();
    let tab2 = handle
        .create_tab(CreateTabRequest {
            url: Some(format!("{base}/page")),
            activate: false,
            ..Default::default()
        })
        .await
        .unwrap();

    // Start slow fetches on BOTH tabs so neither tab's event loop is idle.
    handle
        .tab_evaluate("tab-1", "fetch('/slow'); 'ok'")
        .await
        .unwrap();
    handle
        .tab_evaluate(&tab2.tab_id, "fetch('/slow'); 'ok'")
        .await
        .unwrap();

    // Send BroadcastChannel + localStorage update from tab-2 — must return < 20ms.
    let d_send = fastest(async || {
        handle
            .tab_evaluate(
                &tab2.tab_id,
                "window.__ch.postMessage('ping-xtab'); localStorage.setItem('k', 'v1'); 'sent'",
            )
            .await
            .unwrap();
    })
    .await;
    assert!(
        d_send < Duration::from_millis(20),
        "cross-tab broadcast evaluate must return < 20ms, took {d_send:?}"
    );

    // Poll tab-1 briefly to observe BOTH BroadcastChannel (incl. its microtask) and StorageEvent.
    // Every message arrives; storing the same value again is no change.
    let all_messages = ["ping-xtab"; TRIES].join(",");
    let mut got = serde_json::Value::Null;
    for _ in 0..25 {
        got = handle
            .tab_evaluate_json(
                "tab-1",
                "({ bc: window.__bc.join(','), micro: window.__bcMicro || '', st: window.__st.join(',') })",
            )
            .await
            .unwrap();
        if got["bc"] == all_messages && got["micro"] == "ping-xtab" && got["st"] == "k=v1" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(got["bc"], all_messages);
    assert_eq!(got["micro"], "ping-xtab");
    assert_eq!(got["st"], "k=v1");

    let _ = mgr.destroy_instance(&info.instance_id, false).await;
    server.abort();
}
