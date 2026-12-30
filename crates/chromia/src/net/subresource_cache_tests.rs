use super::*;

fn cc_headers(cc: &str) -> HashMap<String, String> {
    HashMap::from([
        ("cache-control".to_string(), cc.to_string()),
        (
            "content-type".to_string(),
            "application/javascript".to_string(),
        ),
    ])
}

#[test]
fn caches_immutable_and_max_age_and_normalizes_fragments() {
    let cache = SubresourceCache::new();
    let body = Bytes::from_static(b"console.log('bundle');");
    assert!(cache.maybe_insert(
        "GET",
        "https://CDN.Example.COM:443/app.js?v=1#top",
        ResourceType::Script,
        &[],
        200,
        &cc_headers("public, max-age=31536000, immutable"),
        body.clone(),
    ));

    // Fragment-stripped + case/default-port normalized hit.
    let hit = cache
        .get(
            "https://cdn.example.com/app.js?v=1#other",
            ResourceType::Script,
            &[],
        )
        .expect("cache hit");
    assert_eq!(hit.body, body);
    assert_eq!(hit.content_type.as_deref(), Some("application/javascript"));

    // Distinct query string or distinct ResourceType misses.
    assert!(
        cache
            .get(
                "https://cdn.example.com/app.js?v=2",
                ResourceType::Script,
                &[]
            )
            .is_none()
    );
    assert!(
        cache
            .get(
                "https://cdn.example.com/app.js?v=1",
                ResourceType::Stylesheet,
                &[]
            )
            .is_none()
    );

    // `private, max-age="300"` and bare `immutable` are allowed inside a single instance.
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.example.com/a.css",
        ResourceType::Stylesheet,
        &[],
        200,
        &cc_headers(r#"private, foo="a, no-store, b", max-age="300""#),
        Bytes::from_static(b"body{color:red}"),
    ));
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.example.com/font.woff2",
        ResourceType::Font,
        &[],
        200,
        &cc_headers("immutable"),
        Bytes::from_static(b"wOF2"),
    ));
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.example.com/pic.png",
        ResourceType::Image,
        &[],
        200,
        &cc_headers("max-age=60"),
        Bytes::from_static(b"\x89PNG"),
    ));

    let st = cache.stats();
    assert_eq!(st.entries, 4);
    assert_eq!(st.hits, 1);
    assert_eq!(st.misses, 2);
}

#[test]
fn rejects_uncacheable_directives_headers_methods_and_resource_types() {
    let cache = SubresourceCache::new();
    let url = "https://cdn.example.com/x.js";
    let body = Bytes::from_static(b"var x=1;");

    // Cache-Control rejections.
    for cc in [
        "no-store, max-age=3600",
        "no-cache, max-age=3600",
        r#"no-cache="Set-Cookie", max-age=3600"#,
        "max-age=0",
        "max-age=0, immutable",
        "max-age=3600, max-age=0",
        "max-age=-10, immutable",
        "public",
    ] {
        assert!(
            !cache.maybe_insert(
                "GET",
                url,
                ResourceType::Script,
                &[],
                200,
                &cc_headers(cc),
                body.clone()
            ),
            "expected reject for Cache-Control: {cc}"
        );
    }

    // Missing Cache-Control rejected.
    assert!(!cache.maybe_insert(
        "GET",
        url,
        ResourceType::Script,
        &[],
        200,
        &HashMap::new(),
        body.clone(),
    ));

    // Set-Cookie rejected.
    let mut with_cookie = cc_headers("public, max-age=3600, immutable");
    with_cookie.insert("Set-Cookie".into(), "a=1; Path=/".into());
    assert!(!cache.maybe_insert(
        "GET",
        url,
        ResourceType::Script,
        &[],
        200,
        &with_cookie,
        body.clone()
    ));

    // Vary: *, Cookie, Authorization rejected (Vary: Accept-Encoding allowed).
    for vary in ["*", "Accept-Encoding, Cookie", "Authorization"] {
        let mut h = cc_headers("public, max-age=3600");
        h.insert("Vary".into(), vary.into());
        assert!(
            !cache.maybe_insert("GET", url, ResourceType::Script, &[], 200, &h, body.clone()),
            "expected reject for Vary: {vary}"
        );
    }
    let mut vary_ok = cc_headers("public, max-age=3600");
    vary_ok.insert("Vary".into(), "Accept-Encoding".into());
    assert!(cache.maybe_insert(
        "GET",
        url,
        ResourceType::Script,
        &[],
        200,
        &vary_ok,
        body.clone()
    ));

    // Request Authorization / Range / Cache-Control: no-cache|no-store bypasses get & insert.
    for req_hdr in [
        ("Authorization", "Bearer tok"),
        ("Range", "bytes=0-10"),
        ("Cache-Control", "no-cache"),
        ("Cache-Control", "no-store"),
    ] {
        let req = vec![(req_hdr.0.to_string(), req_hdr.1.to_string())];
        assert!(cache.get(url, ResourceType::Script, &req).is_none());
        assert!(!cache.maybe_insert(
            "GET",
            "https://cdn.example.com/auth.js",
            ResourceType::Script,
            &req,
            200,
            &cc_headers("public, max-age=3600"),
            body.clone(),
        ));
    }

    // Non-GET, non-200, empty body, and non-subresource types rejected.
    let ok_cc = cc_headers("public, max-age=3600, immutable");
    assert!(!cache.maybe_insert(
        "POST",
        url,
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        body.clone()
    ));
    assert!(!cache.maybe_insert(
        "GET",
        url,
        ResourceType::Script,
        &[],
        206,
        &ok_cc,
        body.clone()
    ));
    assert!(!cache.maybe_insert(
        "GET",
        url,
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        Bytes::new()
    ));
    for rt in [
        ResourceType::Document,
        ResourceType::Fetch,
        ResourceType::Xhr,
        ResourceType::Media,
        ResourceType::Other,
    ] {
        assert!(!cache.maybe_insert("GET", url, rt, &[], 200, &ok_cc, body.clone()));
    }
}

#[test]
fn enforces_entry_size_cap_lru_eviction_ttl_and_clear() {
    let ok_cc = cc_headers("public, max-age=60");

    // 4 MiB entry cap.
    let default_cache = SubresourceCache::new();
    let too_big = Bytes::from(vec![b'x'; MAX_SUBRESOURCE_CACHE_ENTRY_BYTES + 1]);
    assert!(!default_cache.maybe_insert(
        "GET",
        "https://cdn.example.com/huge.js",
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        too_big,
    ));

    // Bounded LRU eviction: cap 100 bytes; insert A(40), B(40), touch A, insert C(40) -> B evicted!
    let cache = SubresourceCache::with_max_bytes(100);
    let b40 = Bytes::from(vec![b'a'; 40]);
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/a.js",
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        b40.clone()
    ));
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/b.js",
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        b40.clone()
    ));
    assert!(
        cache
            .get("https://cdn.test/a.js", ResourceType::Script, &[])
            .is_some()
    );
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/c.js",
        ResourceType::Script,
        &[],
        200,
        &ok_cc,
        b40
    ));

    let st = cache.stats();
    assert_eq!(st.entries, 2);
    assert_eq!(st.bytes_used, 80);
    assert_eq!(st.evictions, 1);
    assert!(
        cache
            .get("https://cdn.test/b.js", ResourceType::Script, &[])
            .is_none()
    );
    assert!(
        cache
            .get("https://cdn.test/a.js", ResourceType::Script, &[])
            .is_some()
    );
    assert!(
        cache
            .get("https://cdn.test/c.js", ResourceType::Script, &[])
            .is_some()
    );

    // TTL expiration via deterministic clock.
    let t0 = Instant::now();
    assert!(cache.maybe_insert_at(
        "GET",
        "https://cdn.test/short.js",
        ResourceType::Script,
        &[],
        200,
        &cc_headers("max-age=10"),
        Bytes::from_static(b"12345"),
        t0,
    ));
    assert!(
        cache
            .get_at(
                "https://cdn.test/short.js",
                ResourceType::Script,
                &[],
                t0 + Duration::from_secs(9)
            )
            .is_some()
    );
    assert!(
        cache
            .get_at(
                "https://cdn.test/short.js",
                ResourceType::Script,
                &[],
                t0 + Duration::from_secs(10)
            )
            .is_none()
    );

    // clear() frees entries and bytes_used.
    cache.clear();
    let cleared = cache.stats();
    assert_eq!(cleared.entries, 0);
    assert_eq!(cleared.bytes_used, 0);
}

#[test]
fn enforces_entry_count_cap_and_overwrite_at_cap_without_spurious_eviction() {
    let ok_cc = cc_headers("public, max-age=3600");
    let cache = SubresourceCache::with_limits(1024 * 1024, 3);

    // Insert 3 tiny 1-byte entries -> fills entry cap even though bytes_used == 3.
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/1.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"1")
    ));
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/2.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"2")
    ));
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/3.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"3")
    ));
    assert_eq!(cache.stats().entries, 3);
    assert_eq!(cache.stats().bytes_used, 3);
    assert_eq!(cache.stats().evictions, 0);

    // Overwriting an existing key at full entry cap causes 0 evictions and updates bytes_used exactly.
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/2.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"2222")
    ));
    assert_eq!(cache.stats().entries, 3);
    assert_eq!(cache.stats().bytes_used, 6);
    assert_eq!(cache.stats().evictions, 0);

    // Touch 1.gif so 3.gif is LRU; inserting 4.gif evicts 3.gif (entry cap stays 3).
    assert!(
        cache
            .get("https://cdn.test/1.gif", ResourceType::Image, &[])
            .is_some()
    );
    assert!(cache.maybe_insert(
        "GET",
        "https://cdn.test/4.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"44")
    ));
    let st = cache.stats();
    assert_eq!(st.entries, 3);
    assert_eq!(st.bytes_used, 7); // 1 + 4 + 2
    assert_eq!(st.evictions, 1);
    assert!(
        cache
            .get("https://cdn.test/3.gif", ResourceType::Image, &[])
            .is_none()
    );
    assert_eq!(
        cache
            .get("https://cdn.test/2.gif", ResourceType::Image, &[])
            .unwrap()
            .body,
        Bytes::from_static(b"2222")
    );

    // Zero entry cap cleanly rejects inserts.
    let zero = SubresourceCache::with_limits(1024, 0);
    assert!(!zero.maybe_insert(
        "GET",
        "https://cdn.test/a.gif",
        ResourceType::Image,
        &[],
        200,
        &ok_cc,
        Bytes::from_static(b"a")
    ));
}

#[tokio::test]
async fn http_client_cache_precedence_set_cookie_split_vary_and_capture() {
    use crate::net::capture::{CaptureQuery, CaptureRule, NetworkInterceptor, NetworkRulesConfig};
    use crate::net::policy::{MockResponseRule, NetworkPolicy, UrlPattern};
    use crate::net::{HttpClient, NetError};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let immutable_hits = Arc::new(AtomicUsize::new(0));
    let cookie_hits = Arc::new(AtomicUsize::new(0));
    let vary_hits = Arc::new(AtomicUsize::new(0));
    let (ih, ch, vh) = (
        immutable_hits.clone(),
        cookie_hits.clone(),
        vary_hits.clone(),
    );

    let server = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let (ih, ch, vh) = (ih.clone(), ch.clone(), vh.clone());
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let resp = if first.starts_with("GET /bundle.js ") {
                    ih.fetch_add(1, Ordering::Relaxed);
                    let body = "window.__bundle=1;";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nCache-Control: public, max-age=31536000, immutable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first.starts_with("GET /with-cookie.js ") {
                    ch.fetch_add(1, Ordering::Relaxed);
                    let body = "window.__ck=1;";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nCache-Control: public, max-age=3600, immutable\r\nSet-Cookie: sid=1; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first.starts_with("GET /split-vary.js ") {
                    vh.fetch_add(1, Ordering::Relaxed);
                    let body = "window.__vy=1;";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nCache-Control: public, max-age=3600\r\nVary: Cookie\r\nVary: Accept-Encoding\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let cache = Arc::new(SubresourceCache::new());
    let interceptor = Arc::new(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            capture_rules: vec![CaptureRule {
                id: "js".into(),
                url_pattern: UrlPattern::Substring("/bundle.js".into()),
                methods: vec!["GET".into()],
                content_types: vec!["javascript".into()],
                max_body_bytes: 1024,
                capture_request_headers: false,
                capture_request_body: false,
            }],
            ws_capture_rules: vec![],
            policy: NetworkPolicy::default(),
        })
        .unwrap(),
    );

    let profile = crate::stealth::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None)
        .unwrap()
        .with_interceptor(interceptor.clone())
        .with_subresource_cache(cache.clone());

    let bundle_url = format!("http://{addr}/bundle.js");
    // 1. First fetch hits wire and caches.
    let r1 = client
        .get_as(&bundle_url, ResourceType::Script)
        .await
        .unwrap();
    assert_eq!(r1.text(), "window.__bundle=1;");
    assert_eq!(immutable_hits.load(Ordering::Relaxed), 1);
    let m1 = client.meter().snapshot();
    assert_eq!(m1.requests_total, 1);
    assert_eq!(m1.cache_hits, 0);

    // 2. Second fetch (and clone_with_fresh_pool) hits cache with 0 wire bytes + CaptureRule hit!
    let r2 = client
        .get_as(&bundle_url, ResourceType::Script)
        .await
        .unwrap();
    assert_eq!(r2.text(), "window.__bundle=1;");
    let cloned = client.clone_with_fresh_pool().unwrap();
    let r3 = cloned
        .get_as(&bundle_url, ResourceType::Script)
        .await
        .unwrap();
    assert_eq!(r3.text(), "window.__bundle=1;");
    assert_eq!(immutable_hits.load(Ordering::Relaxed), 1);

    let m2 = client.meter().snapshot();
    assert_eq!(m2.requests_total, 1);
    assert_eq!(m2.bytes_rx, m1.bytes_rx);
    assert_eq!(m2.bytes_tx, m1.bytes_tx);
    assert_eq!(m2.cache_hits, 2);
    let caps = interceptor.query(&CaptureQuery::default());
    assert_eq!(caps.len(), 3);
    assert_eq!(caps[1].duration_ms, 0);
    assert_eq!(caps[2].duration_ms, 0);

    // 3. Policy ALWAYS wins over cached entry (Mock & Block).
    interceptor
        .set_rules(NetworkRulesConfig {
            capture_rules: vec![],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                mock_responses: vec![MockResponseRule {
                    id: "override".into(),
                    url_pattern: UrlPattern::Substring("/bundle.js".into()),
                    methods: vec!["GET".into()],
                    status: 200,
                    content_type: Some("application/javascript".into()),
                    headers: HashMap::new(),
                    body: Some("window.__mock=1;".into()),
                    body_base64: None,
                }],
                ..Default::default()
            },
        })
        .unwrap();
    let mocked = client
        .get_as(&bundle_url, ResourceType::Script)
        .await
        .unwrap();
    assert_eq!(mocked.text(), "window.__mock=1;");

    interceptor
        .set_rules(NetworkRulesConfig {
            capture_rules: vec![],
            ws_capture_rules: vec![],
            policy: NetworkPolicy {
                block_url_patterns: vec![UrlPattern::Substring("/bundle.js".into())],
                ..Default::default()
            },
        })
        .unwrap();
    assert!(matches!(
        client.get_as(&bundle_url, ResourceType::Script).await,
        Err(NetError::Blocked(_))
    ));
    interceptor
        .set_rules(NetworkRulesConfig::default())
        .unwrap();

    // 4. Set-Cookie (split into resp.set_cookies) and split Vary: Cookie headers are NEVER cached.
    let ck_url = format!("http://{addr}/with-cookie.js");
    client.get_as(&ck_url, ResourceType::Script).await.unwrap();
    client.get_as(&ck_url, ResourceType::Script).await.unwrap();
    assert_eq!(cookie_hits.load(Ordering::Relaxed), 2);

    let vary_url = format!("http://{addr}/split-vary.js");
    client
        .get_as(&vary_url, ResourceType::Script)
        .await
        .unwrap();
    client
        .get_as(&vary_url, ResourceType::Script)
        .await
        .unwrap();
    assert_eq!(vary_hits.load(Ordering::Relaxed), 2);

    server.abort();
}
