//! End-to-end tests for C1 per-instance cross-tab immutable `SubresourceCache`
//! via REST (`POST /instances` `disable_subresource_cache`,
//! `GET /instances/{id}/network/stats`, `DELETE /instances/{id}/network/cache`)
//! and WebSocket (`network.stats`, `network.clear_cache`), including tenant
//! isolation across instances and Bearer auth / 404 guards.

use crate::fixtures::{TestServer, http_json};
use crate::wave_a_fixture::ws_rpc;
use http::{Method, StatusCode};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct AssetHits {
    js_hits: AtomicUsize,
    css_hits: AtomicUsize,
}

async fn spawn_immutable_asset_server() -> (SocketAddr, Arc<AssetHits>, tokio::task::JoinHandle<()>)
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind immutable asset server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AssetHits::default());
    let server_hits = Arc::clone(&hits);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&server_hits);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 64 * 1024 {
                        break;
                    }
                }
                let raw = String::from_utf8_lossy(&buf);
                let path = raw
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (status, ct, cc, body): (&str, &str, &str, &[u8]) = match path {
                    "/page" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        "no-store",
                        br#"<!doctype html>
<html>
<head>
  <title>Subresource Cache E2E</title>
  <link rel="stylesheet" href="/assets/app.v1.css" />
  <script src="/assets/bundle.v1.js"></script>
</head>
<body>
  <main>
    <h1>Cross-Tab Immutable Asset Verification</h1>
    <p>This document loads an immutable stylesheet and script bundle to verify per-instance caching and tenant isolation.</p>
    <div id="out">pending</div>
  </main>
</body>
</html>"#,
                    ),
                    "/assets/app.v1.css" => {
                        hits.css_hits.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            "text/css",
                            "public, max-age=31536000, immutable",
                            b"body { font-family: sans-serif; color: #111; }",
                        )
                    }
                    "/assets/bundle.v1.js" => {
                        hits.js_hits.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            "application/javascript",
                            "public, max-age=31536000, immutable",
                            b"window.__bundleLoaded = 'v1'; document.addEventListener('DOMContentLoaded', () => { const el = document.getElementById('out'); if (el) el.textContent = 'loaded-v1'; });",
                        )
                    }
                    _ => ("404 Not Found", "text/plain", "no-store", b"not found"),
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nCache-Control: {cc}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    (addr, hits, handle)
}

#[tokio::test]
async fn c1_rest_ws_subresource_cache_cross_tab_isolation_clear_and_opt_out() {
    let (asset_addr, hits, asset_handle) = spawn_immutable_asset_server().await;
    let page_url = format!("http://{asset_addr}/page");
    let mut srv = TestServer::start("c1_cache", 6, None, vec![]).await;
    let base = srv.base_http();
    let base_ws = srv.base_ws();

    // 1. Instance A (default cache ON): Tab 1 fetches JS+CSS from origin once; Tab 2 hits cache.
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "instance_id": "cache-a", "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, nav1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-a/navigate"),
        None,
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tab1 navigate: {nav1}");
    assert_eq!(hits.css_hits.load(Ordering::SeqCst), 1);
    assert_eq!(hits.js_hits.load(Ordering::SeqCst), 1);

    // Open Tab 2 in the SAME instance -> both immutable assets served from cache (0 extra origin hits).
    let (st, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-a/tabs"),
        None,
        Some(json!({ "url": page_url, "activate": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "tab2 create: {tab2}");
    assert_eq!(hits.css_hits.load(Ordering::SeqCst), 1);
    assert_eq!(hits.js_hits.load(Ordering::SeqCst), 1);

    let (st, stats_a) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/cache-a/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "stats_a: {stats_a}");
    assert!(stats_a["cache_hits"].as_u64().unwrap() >= 2);
    assert_eq!(stats_a["subresource_cache"]["entries"], 2);
    assert!(stats_a["subresource_cache"]["bytes_used"].as_u64().unwrap() > 0);
    assert!(stats_a["subresource_cache"]["hits"].as_u64().unwrap() >= 2);

    // 2. Tenant isolation: Instance B MUST NOT see Instance A's cache!
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "instance_id": "cache-b", "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, nav_b) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-b/navigate"),
        None,
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "inst B navigate: {nav_b}");
    assert_eq!(hits.css_hits.load(Ordering::SeqCst), 2);
    assert_eq!(hits.js_hits.load(Ordering::SeqCst), 2);

    let (st, stats_b) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/cache-b/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats_b["subresource_cache"]["hits"], 0);

    // 3. DELETE /network/cache empties Instance A's cache -> reload hits origin again.
    let (st, cleared) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/cache-a/network/cache"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "clear cache: {cleared}");
    assert_eq!(cleared["cleared"], true);
    assert_eq!(cleared["instance_id"], "cache-a");

    let (st, stats_after_clear) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/cache-a/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats_after_clear["subresource_cache"]["entries"], 0);
    assert_eq!(stats_after_clear["subresource_cache"]["bytes_used"], 0);

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-a/navigate"),
        None,
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hits.css_hits.load(Ordering::SeqCst), 3);
    assert_eq!(hits.js_hits.load(Ordering::SeqCst), 3);

    // 4. WebSocket `/ws/instances/cache-a`: `network.stats` + `network.clear_cache`.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{base_ws}/ws/instances/cache-a"))
        .await
        .expect("connect ws");
    let ws_stats = ws_rpc(&mut ws, "s1", "network.stats", json!({})).await;
    assert_eq!(ws_stats["ok"], true);
    assert_eq!(ws_stats["result"]["subresource_cache"]["entries"], 2);

    let ws_clear = ws_rpc(&mut ws, "c1", "network.clear_cache", json!({})).await;
    assert_eq!(ws_clear["ok"], true);
    assert_eq!(ws_clear["result"]["cleared"], true);

    let ws_stats2 = ws_rpc(&mut ws, "s2", "network.stats", json!({})).await;
    assert_eq!(ws_stats2["result"]["subresource_cache"]["entries"], 0);
    let _ = ws.close(None).await;

    // 5. `disable_subresource_cache: true` disables caching and omits `subresource_cache`.
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "instance_id": "cache-off",
            "preset": "chrome_160_windows",
            "disable_subresource_cache": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-off/navigate"),
        None,
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/cache-off/tabs"),
        None,
        Some(json!({ "url": page_url })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(hits.css_hits.load(Ordering::SeqCst), 5);
    assert_eq!(hits.js_hits.load(Ordering::SeqCst), 5);

    let (st, stats_off) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/cache-off/network/stats"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stats_off.get("subresource_cache").is_none());

    srv.stop().await;
    asset_handle.abort();
}

#[tokio::test]
async fn c1_clear_cache_enforces_bearer_auth_and_404() {
    let mut srv = TestServer::start("c1_auth", 2, Some("c1-secret".to_string()), vec![]).await;
    let base = srv.base_http();
    let url = format!("{base}/api/v1/instances/missing/network/cache");

    let (st, err) = http_json(Method::DELETE, &url, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(err["error"]["code"], "unauthorized");

    let (st, err) = http_json(Method::DELETE, &url, Some("c1-secret"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "not_found");

    srv.stop().await;
}
