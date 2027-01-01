//! E2E tests for `chromia_manager` server-wide `default_proxy`, `direct: true`
//! opt-out, per-instance & per-profile proxy precedence, and credential redaction.

use crate::fixtures::{TestServer, http_json, spawn_mock_target_server};
use chromia::net::proxy::ProxyConfig;
use http::{Method, StatusCode};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Minimal local HTTP CONNECT tunnel proxy with optional Basic auth check
/// (pre-encoded `base64("user:pass")`) and connection counter (purely offline
/// on `127.0.0.1:0`).
async fn start_local_connect_proxy(
    expected_basic_b64: Option<&str>,
) -> (u16, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let expected_hdr = expected_basic_b64
        .map(|b64| format!("proxy-authorization: basic {b64}").to_ascii_lowercase());

    let hits_bg = Arc::clone(&hits);
    let handle = tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let hits_conn = Arc::clone(&hits_bg);
            let auth_req = expected_hdr.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(1024);
                let mut byte = [0u8; 1];
                while buf.len() < 8192 {
                    match client.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {
                            buf.push(byte[0]);
                            if buf.ends_with(b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let target = parts.next().unwrap_or("");
                if !method.eq_ignore_ascii_case("CONNECT") || target.is_empty() {
                    let _ = client
                        .write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n")
                        .await;
                    return;
                }
                if let Some(expected) = auth_req {
                    let ok = head
                        .lines()
                        .any(|l| l.trim().to_ascii_lowercase() == expected);
                    if !ok {
                        let _ = client
                            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                            .await;
                        return;
                    }
                }
                let Ok(mut upstream) = TcpStream::connect(target).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                hits_conn.fetch_add(1, Ordering::SeqCst);
                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    (port, hits, handle)
}

#[tokio::test]
async fn server_default_proxy_precedence_direct_opt_out_and_redaction() {
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let target_url = format!("http://{target_addr}");
    // Base64("srvuser:TopSecret!") == "c3J2dXNlcjpUb3BTZWNyZXQh"
    let (proxy_a_port, proxy_a_hits, proxy_a_handle) =
        start_local_connect_proxy(Some("c3J2dXNlcjpUb3BTZWNyZXQh")).await;
    let (proxy_b_port, proxy_b_hits, proxy_b_handle) = start_local_connect_proxy(None).await;

    let default_proxy = ProxyConfig::parse(&format!(
        "http://srvuser:TopSecret!@127.0.0.1:{proxy_a_port}"
    ))
    .unwrap();
    let mut server =
        TestServer::start_with_default_proxy("default_proxy", 8, None, vec![], Some(default_proxy))
            .await;
    let base = server.base_http();

    // 1. /health reports redacted default_proxy (never leaks credentials)
    let (st, health) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        health["default_proxy"],
        format!("http://***@127.0.0.1:{proxy_a_port}")
    );
    assert!(!health.to_string().contains("TopSecret"));
    assert!(!health.to_string().contains("srvuser"));

    // 2. Instance without proxy inherits server default_proxy (Proxy A) & authenticates cleanly
    let (st, inst_default) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_default_id = inst_default["id"].as_str().unwrap().to_string();
    assert_eq!(
        inst_default["proxy"],
        format!("http://***@127.0.0.1:{proxy_a_port}")
    );
    assert!(!inst_default.to_string().contains("TopSecret"));

    let (st, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_default_id}/navigate"),
        None,
        Some(json!({ "url": format!("{target_url}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "default-proxy nav failed: {nav}");
    assert!(
        proxy_a_hits.load(Ordering::SeqCst) >= 1,
        "expected traffic through server default proxy A"
    );
    let hits_a_after_default = proxy_a_hits.load(Ordering::SeqCst);

    // 3. Instance with `direct: true` bypasses server default_proxy completely
    let (st, inst_direct) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "direct": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_direct_id = inst_direct["id"].as_str().unwrap().to_string();
    assert!(inst_direct["proxy"].is_null());

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_direct_id}/navigate"),
        None,
        Some(json!({ "url": format!("{target_url}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        proxy_a_hits.load(Ordering::SeqCst),
        hits_a_after_default,
        "direct:true instance must not route through default proxy A"
    );

    // 4. Explicit per-instance proxy (Proxy B) overrides server default_proxy (Proxy A)
    let (st, inst_override) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "proxy": format!("http://127.0.0.1:{proxy_b_port}") })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_override_id = inst_override["id"].as_str().unwrap().to_string();
    assert_eq!(
        inst_override["proxy"],
        format!("http://127.0.0.1:{proxy_b_port}")
    );
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_override_id}/navigate"),
        None,
        Some(json!({ "url": format!("{target_url}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(proxy_b_hits.load(Ordering::SeqCst) >= 1);
    assert_eq!(proxy_a_hits.load(Ordering::SeqCst), hits_a_after_default);

    // 5. Profile with its own proxy (Proxy B) takes precedence over server default_proxy;
    //    profile without proxy falls back to server default_proxy (Proxy A).
    let (st, prof_with_proxy) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({
            "name": "prof-proxy-b",
            "proxy": format!("http://127.0.0.1:{proxy_b_port}")
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let prof_b_id = prof_with_proxy["id"].as_str().unwrap().to_string();

    let (st, inst_prof_b) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "profile_id": prof_b_id })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        inst_prof_b["proxy"],
        format!("http://127.0.0.1:{proxy_b_port}")
    );

    let (st, prof_no_proxy) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({ "name": "prof-no-proxy" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let prof_none_id = prof_no_proxy["id"].as_str().unwrap().to_string();

    let (st, inst_prof_none) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "profile_id": prof_none_id })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        inst_prof_none["proxy"],
        format!("http://***@127.0.0.1:{proxy_a_port}")
    );

    // 6. Specifying both `proxy` and `direct: true` is rejected with 400
    let (st, conflict) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "proxy": format!("http://127.0.0.1:{proxy_b_port}"),
            "direct": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(conflict["error"]["code"], "conflicting_proxy_options");

    server.stop().await;
    target_handle.abort();
    proxy_a_handle.abort();
    proxy_b_handle.abort();
}

#[tokio::test]
async fn server_auto_detected_proxy_honors_bypass_while_explicit_proxy_does_not() {
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let target_url = format!("http://{target_addr}");
    let (proxy_port, proxy_hits, proxy_handle) = start_local_connect_proxy(None).await;

    // Server default proxy configured WITH bypass = ["127.0.0.1"] (simulating OS
    // ExceptionsList / NO_PROXY): default instance bypasses loopback directly,
    // whereas an explicit per-instance proxy MUST still tunnel 127.0.0.1.
    let default_proxy = ProxyConfig::parse(&format!("http://127.0.0.1:{proxy_port}")).unwrap();
    let mut server = TestServer::start_with_proxy_and_bypass(
        "proxy_bypass",
        4,
        None,
        vec![],
        Some(default_proxy),
        vec!["127.0.0.1".into()],
    )
    .await;
    let base = server.base_http();

    let (st, inst_auto) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_auto_id = inst_auto["id"].as_str().unwrap().to_string();
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_auto_id}/navigate"),
        None,
        Some(json!({ "url": format!("{target_url}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        proxy_hits.load(Ordering::SeqCst),
        0,
        "auto-detected proxy with 127.0.0.1 bypass must connect directly"
    );

    let (st, inst_explicit) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "proxy": format!("http://127.0.0.1:{proxy_port}") })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inst_explicit_id = inst_explicit["id"].as_str().unwrap().to_string();
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_explicit_id}/navigate"),
        None,
        Some(json!({ "url": format!("{target_url}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        proxy_hits.load(Ordering::SeqCst) >= 1,
        "explicit per-instance proxy must never inherit ambient bypass list"
    );

    server.stop().await;
    target_handle.abort();
    proxy_handle.abort();
}
