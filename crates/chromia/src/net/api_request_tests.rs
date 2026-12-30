use super::*;
use crate::net::capture::{CaptureQuery, CaptureRule, NetworkInterceptor, NetworkRulesConfig};
use crate::net::policy::{MockResponseRule, NetworkPolicy, UrlPattern};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn api_request_shares_cookies_follows_redirects_and_meters_capture() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 512];
                while buf.len() < 8192 {
                    let Ok(n) = sock.read(&mut tmp).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.starts_with("POST /login ") {
                    "HTTP/1.1 302 Found\r\nSet-Cookie: sid=tok42; Path=/; HttpOnly\r\nLocation: /me\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else if first_line.starts_with("GET /me ") {
                    let has_cookie = req.to_ascii_lowercase().contains("cookie: sid=tok42");
                    let body = format!(r#"{{"authed":{has_cookie}}}"#);
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("HEAD /ping ") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 999\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let interceptor = Arc::new(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            capture_rules: vec![CaptureRule {
                id: "me".into(),
                url_pattern: UrlPattern::Substring("/me".into()),
                methods: vec!["GET".into()],
                content_types: vec!["json".into()],
                max_body_bytes: 1024,
                capture_request_headers: false,
                capture_request_body: false,
            }],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                block_url_patterns: vec![UrlPattern::Substring("/blocked".into())],
                mock_responses: vec![MockResponseRule {
                    id: "m1".into(),
                    url_pattern: UrlPattern::Substring("/mocked".into()),
                    methods: vec![],
                    status: 201,
                    content_type: Some("application/json".into()),
                    headers: HashMap::new(),
                    body: Some(r#"{"mock":true}"#.into()),
                    body_base64: None,
                }],
                ..Default::default()
            },
        })
        .unwrap(),
    );

    let profile = crate::stealth::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None)
        .unwrap()
        .with_interceptor(interceptor.clone());

    // 1. POST /login -> 302 Set-Cookie -> GET /me with shared CookieJar.
    let mut login_req = ApiRequestOptions::get(format!("http://{addr}/login"));
    login_req.method = "POST".into();
    login_req.body = Some("user=a".into());
    let resp = client.send_api_request(&login_req).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.redirects, 1);
    assert_eq!(resp.body_text.as_deref(), Some(r#"{"authed":true}"#));
    assert!(!resp.is_binary);

    let caps = interceptor.query(&CaptureQuery::default());
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].rule_id, "me");
    assert_eq!(caps[0].body_text.as_deref(), Some(r#"{"authed":true}"#));
    let jar_cookie = client
        .cookies_for_url(&Url::parse(&format!("http://{addr}/me")).unwrap())
        .await
        .unwrap_or_default();
    assert!(jar_cookie.contains("sid=tok42"));

    // 2. HEAD request does not hang despite non-zero Content-Length.
    let mut head_req = ApiRequestOptions::get(format!("http://{addr}/ping"));
    head_req.method = "HEAD".into();
    let head_resp = client.send_api_request(&head_req).await.unwrap();
    assert_eq!(head_resp.status, 200);
    assert_eq!(head_resp.bytes_rx, 0);

    // 3. Policy Block & Mock enforced + metered.
    assert!(matches!(
        client
            .send_api_request(&ApiRequestOptions::get(format!("http://{addr}/blocked")))
            .await,
        Err(ApiRequestError::Blocked(_))
    ));
    let mocked = client
        .send_api_request(&ApiRequestOptions::get(format!("http://{addr}/mocked")))
        .await
        .unwrap();
    assert_eq!(mocked.status, 201);
    assert_eq!(mocked.body_text.as_deref(), Some(r#"{"mock":true}"#));

    // 4. Rejects non-HTTP(S) scheme.
    assert!(matches!(
        client
            .send_api_request(&ApiRequestOptions::get("file:///etc/passwd"))
            .await,
        Err(ApiRequestError::InvalidRequest(_))
    ));

    let snap = client.meter().snapshot();
    assert_eq!(snap.requests_total, 3);
    assert_eq!(snap.requests_blocked, 1);
    assert_eq!(snap.requests_mocked, 1);
    assert!(snap.bytes_tx > 0 && snap.bytes_rx > 0);
    let _ = server.await;
}

#[tokio::test]
async fn page_fetch_honors_block_mock_capture_and_zero_js_footprint() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 512];
                while buf.len() < 8192 {
                    let Ok(n) = sock.read(&mut tmp).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let first = req.lines().next().unwrap_or("");
                let resp = if first.starts_with("GET /api/live ") {
                    let body = r#"{"source":"live","ok":true}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = concat!(
                        "<!doctype html><html><body><script>",
                        "window.__out = {};",
                        "Promise.all([",
                        "  fetch('/api/live').then(r => r.json()).then(d => { window.__out.live = d; }),",
                        "  fetch('/api/mock').then(r => r.json()).then(d => { window.__out.mock = d; }),",
                        "  fetch('/api/block').then(() => { window.__out.blocked = false; }).catch(() => { window.__out.blocked = true; })",
                        "]).then(() => { window.__done = true; });",
                        "</script></body></html>"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let interceptor = Arc::new(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            capture_rules: vec![CaptureRule {
                id: "live-api".into(),
                url_pattern: UrlPattern::Substring("/api/live".into()),
                methods: vec!["GET".into()],
                content_types: vec!["json".into()],
                max_body_bytes: 1024,
                capture_request_headers: false,
                capture_request_body: false,
            }],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                block_url_patterns: vec![UrlPattern::Substring("/api/block".into())],
                mock_responses: vec![MockResponseRule {
                    id: "mock-1".into(),
                    url_pattern: UrlPattern::Substring("/api/mock".into()),
                    methods: vec!["GET".into()],
                    status: 200,
                    content_type: Some("application/json".into()),
                    headers: HashMap::new(),
                    body: Some(r#"{"source":"mock"}"#.into()),
                    body_base64: None,
                }],
                ..Default::default()
            },
        })
        .unwrap(),
    );

    let profile = crate::stealth::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None)
        .unwrap()
        .with_interceptor(interceptor.clone());
    let mut page =
        crate::Page::navigate_with_client(&format!("http://{addr}/"), profile, client.clone(), 1)
            .await
            .unwrap();

    let wait_res = page
        .wait_for(&crate::WaitForOptions {
            function: Some("() => window.__done === true".into()),
            timeout_ms: Some(3_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(wait_res.matched);

    let out: serde_json::Value =
        serde_json::from_str(&page.evaluate("JSON.stringify(window.__out)").unwrap()).unwrap();
    assert_eq!(out["live"]["source"], "live");
    assert_eq!(out["mock"]["source"], "mock");
    assert_eq!(out["blocked"], true);

    // Zero JS footprint: no leaked chromia/policy/intercept/bandwidth globals or symbols on globalThis.
    assert_eq!(
        page.evaluate(
            "Reflect.ownKeys(globalThis).filter(k => typeof k === 'symbol' || /chromia|__bo_|intercept|bandwidth|networkRule/i.test(String(k))).length"
        )
        .unwrap(),
        "0"
    );

    // Capture ring recorded /api/live; meter counted live + blocked + mocked.
    let caps = interceptor.query(&CaptureQuery::default());
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].rule_id, "live-api");
    assert_eq!(
        caps[0].body_text.as_deref(),
        Some(r#"{"source":"live","ok":true}"#)
    );
    let snap = client.meter().snapshot();
    assert!(snap.requests_total >= 2);
    assert_eq!(snap.requests_blocked, 1);
    assert_eq!(snap.requests_mocked, 1);
    let _ = server.await;
}

#[test]
fn sanitize_redirect_state_strips_credentials_and_https_downgrade_referer() {
    let https_a = Url::parse("https://secure.example/private/step1").unwrap();
    let http_b = Url::parse("http://plain.example/step2").unwrap();
    let https_same = Url::parse("https://secure.example/private/step2").unwrap();

    // Same-origin HTTPS -> HTTPS preserves credentials and referer.
    let mut same_hdrs = vec![
        ("authorization".into(), "Bearer tok".into()),
        ("proxy-authorization".into(), "Basic abc".into()),
        ("cookie".into(), "a=1".into()),
        ("referer".into(), "https://secure.example/origin".into()),
        ("origin".into(), "https://secure.example".into()),
        ("x-custom".into(), "keep".into()),
    ];
    let mut same_ref = Some("https://secure.example/origin".to_string());
    let mut same_orig = Some("https://secure.example".to_string());
    sanitize_redirect_state(
        &https_a,
        &https_same,
        &mut same_hdrs,
        &mut same_ref,
        &mut same_orig,
    );
    assert_eq!(same_hdrs.len(), 6);
    assert!(same_ref.is_some());
    assert!(same_orig.is_some());

    // HTTPS -> HTTP downgrade strips credentials AND clears referer/origin.
    let mut down_hdrs = same_hdrs.clone();
    let mut down_ref = same_ref.clone();
    let mut down_orig = same_orig.clone();
    sanitize_redirect_state(
        &https_a,
        &http_b,
        &mut down_hdrs,
        &mut down_ref,
        &mut down_orig,
    );
    assert_eq!(down_hdrs, vec![("x-custom".into(), "keep".into())]);
    assert!(down_ref.is_none());
    assert!(down_orig.is_none());
}

#[tokio::test]
async fn api_request_strips_https_referer_on_http_and_proxy_auth_cross_origin() {
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();

    let srv_a = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener_a.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_lower = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            // Hop 0 targets http:// with an https:// referer -> must NOT leak referer/origin!
            assert!(
                !req_lower.contains("referer:"),
                "https referer leaked on http request: {req_lower}"
            );
            assert!(
                !req_lower.contains("origin: https://"),
                "https origin leaked on http request: {req_lower}"
            );
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_b}/dest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let srv_b = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener_b.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_lower = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            let body = serde_json::json!({
                "has_auth": req_lower.contains("authorization:"),
                "has_proxy_auth": req_lower.contains("proxy-authorization:"),
                "has_cookie": req_lower.contains("cookie:"),
                "has_referer": req_lower.contains("referer:"),
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let profile = crate::stealth::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let mut opts = ApiRequestOptions::get(format!("http://{addr_a}/start"));
    opts.referer = Some("https://secret.example/private?tok=42".into());
    opts.headers
        .insert("Authorization".into(), "Bearer secret".into());
    opts.headers
        .insert("Proxy-Authorization".into(), "Basic c2VjcmV0".into());
    opts.headers.insert("Cookie".into(), "sid=abc".into());

    let resp = client.send_api_request(&opts).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.redirects, 1);
    let parsed: serde_json::Value =
        serde_json::from_str(resp.body_text.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["has_auth"], false);
    assert_eq!(parsed["has_proxy_auth"], false);
    assert_eq!(parsed["has_cookie"], false);
    assert_eq!(parsed["has_referer"], false);

    // Pre-decode base64 bound rejects oversized payload before allocating decoded bytes.
    let mut huge = ApiRequestOptions::get(format!("http://{addr_a}/unused"));
    huge.method = "POST".into();
    huge.body_base64 = Some("A".repeat(MAX_API_REQUEST_BODY_BASE64_LEN + 4));
    assert!(matches!(
        client.send_api_request(&huge).await,
        Err(ApiRequestError::InvalidRequest(_))
    ));

    let _ = tokio::join!(srv_a, srv_b);
}

#[tokio::test]
async fn async_xhr_and_fetch_block_resist_header_spoofing_and_direct_post_honors_policy() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let hits_req = hits_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let resp = if first.starts_with("GET /app.js ") {
                    let body = "console.log('direct-nav-ok');";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first.starts_with("GET /page ") {
                    let body = concat!(
                        "<!doctype html><html><head><link rel=\"stylesheet\" href=\"/theme?v=2\"></head><body><script>",
                        "window.__r = {};",
                        "const x = new XMLHttpRequest();",
                        "x.open('GET', '/xhr-spoof', true);",
                        "x.setRequestHeader('x-chromia-request-type', 'document');",
                        "x.onerror = () => { window.__r.xhrBlocked = true; };",
                        "x.onload = () => { window.__r.xhrBlocked = false; };",
                        "x.send();",
                        "fetch('/fetch-spoof', { headers: { 'x-chromia-request-type': 'document' } })",
                        "  .then(() => { window.__r.fetchBlocked = false; })",
                        "  .catch(() => { window.__r.fetchBlocked = true; });",
                        "</script></body></html>"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    hits_req.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let interceptor = Arc::new(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            capture_rules: vec![],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                block_resource_types: vec![
                    ResourceType::Xhr,
                    ResourceType::Fetch,
                    ResourceType::Stylesheet,
                    ResourceType::Script,
                ],
                block_url_patterns: vec![UrlPattern::Substring("/direct-block".into())],
                allow_url_patterns: vec![],
                mock_responses: vec![MockResponseRule {
                    id: "direct-mock".into(),
                    url_pattern: UrlPattern::Substring("/direct-mock".into()),
                    methods: vec!["POST".into()],
                    status: 202,
                    content_type: Some("application/json".into()),
                    headers: HashMap::new(),
                    body: Some(r#"{"direct":true}"#.into()),
                    body_base64: None,
                }],
            },
        })
        .unwrap(),
    );

    let profile = crate::stealth::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None)
        .unwrap()
        .with_interceptor(interceptor);

    // 1. Direct top-level navigation to /app.js is Document, NOT blocked by Script rule.
    let direct_js = client.get(&format!("http://{addr}/app.js")).await.unwrap();
    assert_eq!(direct_js.status, 200);
    assert_eq!(direct_js.text(), "console.log('direct-nav-ok');");

    // 2. post_bytes_with_exact_headers_direct honors block & mock without touching the wire.
    assert!(matches!(
        client
            .post_bytes_with_exact_headers_direct(&format!("http://{addr}/direct-block"), b"x", &[])
            .await,
        Err(crate::net::NetError::Blocked(_))
    ));
    let direct_mock = client
        .post_bytes_with_exact_headers_direct(&format!("http://{addr}/direct-mock"), b"x", &[])
        .await
        .unwrap();
    assert_eq!(direct_mock.status, 202);
    assert_eq!(direct_mock.text(), r#"{"direct":true}"#);

    // 3. Extensionless static <link rel="stylesheet" href="/theme?v=2">, spoofed async XHR,
    //    and spoofed fetch() are ALL blocked cleanly with 0 upstream hits.
    let mut page = crate::Page::navigate_with_client(
        &format!("http://{addr}/page"),
        profile,
        client.clone(),
        1,
    )
    .await
    .unwrap();
    let wait_res = page
        .wait_for(&crate::WaitForOptions {
            function: Some(
                "() => window.__r.xhrBlocked === true && window.__r.fetchBlocked === true".into(),
            ),
            timeout_ms: Some(3_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(wait_res.matched);
    assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);

    server.abort();
}
