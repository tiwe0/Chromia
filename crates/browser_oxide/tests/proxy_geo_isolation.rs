//! Offline end-to-end integration tests for:
//! 1. Strict per-instance proxy isolation (HTTP CONNECT with auth + SOCKS5 with auth)
//!    with zero cookie or proxy bleed across concurrent browser instances.
//! 2. Pre-launch IP geolocation probing strictly through each instance's isolated
//!    proxy, verifying end-to-end auto-calibration of:
//!    - `Intl.DateTimeFormat().resolvedOptions().timeZone`
//!    - `navigator.language` and `navigator.languages`
//!    - HTTP `Accept-Language` request header
//! 3. Multi-instance `InstanceManager` lifecycle: create, max-instance concurrency
//!    limit, navigate, evaluate, content, query_text, export/import/save state,
//!    destroy with state persistence, and relaunch restoring cookies/localStorage/IndexedDB.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use browser_oxide::host::{CreateInstanceRequest, HostError, InstanceManager};
use browser_oxide::net::geo_probe::{probe_geo, GeoProbeConfig};
use browser_oxide::net::HttpClient;
use browser_oxide::profile_store::{
    FsProfileStore, PersistedCookie, PersistedState, ProfileConfig,
};
use browser_oxide::stealth::presets;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Recorded HTTP request seen by our local mock target server.
#[derive(Debug, Clone)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
}

/// Spawn a local HTTP/1.1 mock GeoIP JSON server returning `(status, body)`.
async fn spawn_mock_json_server(status: u16, body: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(1024);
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
                let reason = if status == 200 { "OK" } else { "Error" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\n\
                     Content-Type: application/json\r\n\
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

/// Spawn a local mock HTML target server that:
/// - Records every incoming request's path and lowercased headers.
/// - Sets `Set-Cookie: <cookie_kv>; Path=/` when configured.
/// - Serves `html_body`.
async fn spawn_mock_target_server(
    cookie_to_set: Option<String>,
    html_body: String,
) -> (u16, Arc<Mutex<Vec<RecordedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_clone = recorded.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let cookie = cookie_to_set.clone();
            let html = html_body.clone();
            let rec = rec_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 1024];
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
                let mut lines = head.lines();
                let req_line = lines.next().unwrap_or_default();
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                rec.lock().unwrap().push(RecordedRequest { path, headers });

                let set_cookie_hdr = cookie
                    .as_deref()
                    .map(|c| format!("Set-Cookie: {c}; Path=/\r\n"))
                    .unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html; charset=utf-8\r\n\
                     {set_cookie_hdr}\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (port, recorded)
}

/// Spawn a multi-connection local HTTP CONNECT proxy.
///
/// `routes` maps virtual `host:port` targets (e.g. `geo.proxy-test.invalid:80`)
/// to actual local `127.0.0.1:<port>` listeners so tests can prove traffic MUST
/// traverse this proxy and cannot possibly have used direct host DNS!
async fn spawn_http_connect_proxy(
    expected_auth: Option<(String, String)>,
    routes: HashMap<String, u16>,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let expected_auth = expected_auth.clone();
            let routes = routes.clone();
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                let mut head = Vec::with_capacity(512);
                let mut tmp = [0u8; 256];
                loop {
                    let n = match client.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    head.extend_from_slice(&tmp[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head_str = String::from_utf8_lossy(&head);
                let first = head_str.lines().next().unwrap_or_default();
                let target = match first.split_whitespace().nth(1) {
                    Some(t) if first.starts_with("CONNECT ") => t.to_string(),
                    _ => {
                        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                        return;
                    }
                };

                if let Some((ref user, ref pass)) = expected_auth {
                    let expected_token =
                        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                    let got = head_str
                        .lines()
                        .find_map(|l| l.strip_prefix("Proxy-Authorization: Basic "))
                        .map(str::trim);
                    if got != Some(expected_token.as_str()) {
                        let _ = client
                            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                            .await;
                        return;
                    }
                }

                let connect_addr = if let Some(&local_port) = routes.get(&target) {
                    format!("127.0.0.1:{local_port}")
                } else {
                    target
                };

                let upstream = match TcpStream::connect(&connect_addr).await {
                    Ok(s) => s,
                    Err(_) => {
                        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    }
                };

                hits.fetch_add(1, Ordering::SeqCst);
                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }

                pipe_bidirectional(client, upstream).await;
            });
        }
    });

    (port, hits)
}

/// Spawn a multi-connection local RFC 1928 / RFC 1929 SOCKS5 proxy supporting
/// optional username/password auth and virtual hostname route remapping.
async fn spawn_socks5_proxy(
    expected_auth: Option<(String, String)>,
    routes: HashMap<String, u16>,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let expected_auth = expected_auth.clone();
            let routes = routes.clone();
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                // Phase 1: greeting
                let mut greet_head = [0u8; 2];
                if client.read_exact(&mut greet_head).await.is_err() || greet_head[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0u8; greet_head[1] as usize];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }

                if let Some((ref exp_user, ref exp_pass)) = expected_auth {
                    if !methods.contains(&0x02) {
                        let _ = client.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    if client.write_all(&[0x05, 0x02]).await.is_err() {
                        return;
                    }
                    // Phase 2: RFC 1929 username/password
                    let mut uhead = [0u8; 2];
                    if client.read_exact(&mut uhead).await.is_err() || uhead[0] != 0x01 {
                        return;
                    }
                    let mut ubuf = vec![0u8; uhead[1] as usize];
                    if client.read_exact(&mut ubuf).await.is_err() {
                        return;
                    }
                    let mut plen = [0u8; 1];
                    if client.read_exact(&mut plen).await.is_err() {
                        return;
                    }
                    let mut pbuf = vec![0u8; plen[0] as usize];
                    if client.read_exact(&mut pbuf).await.is_err() {
                        return;
                    }
                    if ubuf == exp_user.as_bytes() && pbuf == exp_pass.as_bytes() {
                        if client.write_all(&[0x01, 0x00]).await.is_err() {
                            return;
                        }
                    } else {
                        let _ = client.write_all(&[0x01, 0x01]).await;
                        return;
                    }
                } else {
                    if !methods.contains(&0x00) {
                        let _ = client.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    if client.write_all(&[0x05, 0x00]).await.is_err() {
                        return;
                    }
                }

                // Phase 3: CONNECT
                let mut req_head = [0u8; 4];
                if client.read_exact(&mut req_head).await.is_err()
                    || req_head[0] != 0x05
                    || req_head[1] != 0x01
                {
                    let _ = client
                        .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                }
                let dst_host = match req_head[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).await.is_err() {
                            return;
                        }
                        let mut host = vec![0u8; len[0] as usize];
                        if client.read_exact(&mut host).await.is_err() {
                            return;
                        }
                        String::from_utf8_lossy(&host).to_string()
                    }
                    0x04 => {
                        let mut ip = [0u8; 16];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        format!("[{}]", std::net::Ipv6Addr::from(ip))
                    }
                    _ => return,
                };
                let mut pbytes = [0u8; 2];
                if client.read_exact(&mut pbytes).await.is_err() {
                    return;
                }
                let dst_port = u16::from_be_bytes(pbytes);
                let target_key = format!("{dst_host}:{dst_port}");

                let connect_addr = if let Some(&local_port) = routes.get(&target_key) {
                    format!("127.0.0.1:{local_port}")
                } else {
                    target_key
                };

                let upstream = match TcpStream::connect(&connect_addr).await {
                    Ok(s) => s,
                    Err(_) => {
                        let _ = client
                            .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                            .await;
                        return;
                    }
                };

                hits.fetch_add(1, Ordering::SeqCst);
                if client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                    .await
                    .is_err()
                {
                    return;
                }

                pipe_bidirectional(client, upstream).await;
            });
        }
    });

    (port, hits)
}

async fn pipe_bidirectional(client: TcpStream, upstream: TcpStream) {
    let (mut cr, mut cw) = client.into_split();
    let (mut ur, mut uw) = upstream.into_split();
    let a = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut cr, &mut uw).await;
        let _ = uw.shutdown().await;
    });
    let b = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut ur, &mut cw).await;
        let _ = cw.shutdown().await;
    });
    let _ = tokio::join!(a, b);
}

#[tokio::test]
async fn concurrent_instances_have_isolated_proxies_cookies_and_geo_calibration() {
    // Two distinct mock GeoIP backends (JP via HTTP CONNECT proxy, DE via SOCKS5 proxy).
    let geo_jp_port = spawn_mock_json_server(
        200,
        r#"{
            "ip": "203.0.113.81",
            "success": true,
            "country_code": "JP",
            "region": "Tokyo",
            "city": "Tokyo",
            "latitude": 35.6762,
            "longitude": 139.6503,
            "connection": { "isp": "NTT Japan" },
            "timezone": { "id": "Asia/Tokyo" }
        }"#
        .to_string(),
    )
    .await;

    let geo_de_port = spawn_mock_json_server(
        200,
        r#"{
            "ip": "198.51.100.49",
            "country": "DE",
            "region": "Berlin",
            "city": "Berlin",
            "loc": "52.5200,13.4050",
            "org": "AS24940 Hetzner Online",
            "timezone": "Europe/Berlin"
        }"#
        .to_string(),
    )
    .await;

    // Two distinct target backends returning distinct Set-Cookie tokens so we
    // can prove zero cookie bleed AND observe calibrated Accept-Language headers.
    let target_html = r#"<!doctype html>
<html>
  <head><title>Proxy Geo Test</title></head>
  <body>
    <h1 id="headline">Isolated Environment</h1>
  </body>
</html>"#
        .to_string();

    let (target_a_port, reqs_a) =
        spawn_mock_target_server(Some("session_owner=alpha_jp".into()), target_html.clone()).await;
    let (target_b_port, reqs_b) =
        spawn_mock_target_server(Some("session_owner=beta_de".into()), target_html).await;

    // Virtual unresolvable `.invalid` hostnames prove traffic MUST go through each
    // instance's proxy — direct DNS would always fail.
    let mut routes_a = HashMap::new();
    routes_a.insert("geo.proxy-test.invalid:80".to_string(), geo_jp_port);
    routes_a.insert("target.proxy-test.invalid:80".to_string(), target_a_port);

    let mut routes_b = HashMap::new();
    routes_b.insert("geo.proxy-test.invalid:80".to_string(), geo_de_port);
    routes_b.insert("target.proxy-test.invalid:80".to_string(), target_b_port);

    let (http_proxy_port, http_proxy_hits) =
        spawn_http_connect_proxy(Some(("alice".into(), "passA!".into())), routes_a).await;
    let (socks5_proxy_port, socks5_proxy_hits) =
        spawn_socks5_proxy(Some(("bob".into(), "passB!".into())), routes_b).await;

    let manager = InstanceManager::new(4)
        .with_default_geo_probe(GeoProbeConfig::single("http://geo.proxy-test.invalid/json"));

    // Launch both instances concurrently — one through HTTP CONNECT (JP),
    // one through SOCKS5 (DE). Both start from the same US English preset so
    // geo auto-calibration MUST rewrite timezone + language + languages.
    let req_jp = CreateInstanceRequest {
        instance_id: Some("inst-jp".into()),
        profile: Some(presets::chrome_148_windows()),
        proxy: Some(format!("http://alice:passA!@127.0.0.1:{http_proxy_port}")),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };
    let req_de = CreateInstanceRequest {
        instance_id: Some("inst-de".into()),
        profile: Some(presets::chrome_148_windows()),
        proxy: Some(format!(
            "socks5h://bob:passB!@127.0.0.1:{socks5_proxy_port}"
        )),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };

    let (info_jp, info_de) = tokio::try_join!(
        manager.create_instance(req_jp),
        manager.create_instance(req_de)
    )
    .expect("both proxied instances should launch and geo-calibrate cleanly");

    // Verify redacted proxy URLs (no password leak) and observed GeoInfo.
    assert_eq!(
        info_jp.proxy.as_deref(),
        Some(format!("http://***@127.0.0.1:{http_proxy_port}").as_str())
    );
    assert_eq!(
        info_de.proxy.as_deref(),
        Some(format!("socks5://***@127.0.0.1:{socks5_proxy_port}").as_str())
    );
    assert_eq!(info_jp.geo.as_ref().unwrap().ip, "203.0.113.81");
    assert_eq!(info_jp.geo.as_ref().unwrap().country_code, "JP");
    assert_eq!(info_jp.timezone, "Asia/Tokyo");
    assert_eq!(info_jp.language, "ja-JP");

    assert_eq!(info_de.geo.as_ref().unwrap().ip, "198.51.100.49");
    assert_eq!(info_de.geo.as_ref().unwrap().country_code, "DE");
    assert_eq!(info_de.timezone, "Europe/Berlin");
    assert_eq!(info_de.language, "de-DE");

    // Navigate both instances concurrently to the SAME virtual URL; each proxy
    // routes it to its own target server.
    let (snap_jp, snap_de) = tokio::try_join!(
        manager.navigate("inst-jp", "http://target.proxy-test.invalid/first", 1),
        manager.navigate("inst-de", "http://target.proxy-test.invalid/first", 1),
    )
    .expect("concurrent proxied navigations should succeed");

    assert_eq!(snap_jp.title, "Proxy Geo Test");
    assert_eq!(snap_de.title, "Proxy Geo Test");

    // Verify JS Intl timezone + navigator.language(s) + document.cookie isolation.
    let tz_jp = manager
        .evaluate(
            "inst-jp",
            "Intl.DateTimeFormat().resolvedOptions().timeZone",
        )
        .await
        .unwrap();
    let lang_jp = manager
        .evaluate(
            "inst-jp",
            "navigator.language + '|' + navigator.languages.join(',')",
        )
        .await
        .unwrap();
    let cookie_jp = manager
        .evaluate("inst-jp", "document.cookie")
        .await
        .unwrap();

    assert_eq!(tz_jp, "Asia/Tokyo");
    assert_eq!(lang_jp, "ja-JP|ja-JP,ja,en-US,en");
    assert!(
        cookie_jp.contains("session_owner=alpha_jp"),
        "got: {cookie_jp}"
    );
    assert!(!cookie_jp.contains("beta_de"), "cookie bled from inst-de!");

    let tz_de = manager
        .evaluate(
            "inst-de",
            "Intl.DateTimeFormat().resolvedOptions().timeZone",
        )
        .await
        .unwrap();
    let lang_de = manager
        .evaluate(
            "inst-de",
            "navigator.language + '|' + navigator.languages.join(',')",
        )
        .await
        .unwrap();
    let cookie_de = manager
        .evaluate("inst-de", "document.cookie")
        .await
        .unwrap();

    assert_eq!(tz_de, "Europe/Berlin");
    assert_eq!(lang_de, "de-DE|de-DE,de,en-US,en");
    assert!(
        cookie_de.contains("session_owner=beta_de"),
        "got: {cookie_de}"
    );
    assert!(!cookie_de.contains("alpha_jp"), "cookie bled from inst-jp!");

    // Perform a second navigation on each instance to verify cookies are sent
    // back strictly within each instance's isolated jar & proxy.
    let _ = tokio::try_join!(
        manager.navigate("inst-jp", "http://target.proxy-test.invalid/second", 1),
        manager.navigate("inst-de", "http://target.proxy-test.invalid/second", 1),
    )
    .unwrap();

    // Verify both proxies actually carried the traffic (geo + 2 target navs each).
    assert!(
        http_proxy_hits.load(Ordering::SeqCst) >= 3,
        "HTTP CONNECT proxy should carry geo + navigations"
    );
    assert!(
        socks5_proxy_hits.load(Ordering::SeqCst) >= 3,
        "SOCKS5 proxy should carry geo + navigations"
    );

    // Inspect recorded HTTP headers on both target servers.
    let a_reqs = reqs_a.lock().unwrap().clone();
    let b_reqs = reqs_b.lock().unwrap().clone();
    assert_eq!(a_reqs.len(), 2);
    assert_eq!(b_reqs.len(), 2);
    assert_eq!(a_reqs[0].path, "/first");
    assert_eq!(a_reqs[1].path, "/second");
    assert_eq!(b_reqs[0].path, "/first");
    assert_eq!(b_reqs[1].path, "/second");

    let accept_lang_a = a_reqs[0].headers.get("accept-language").unwrap();
    assert!(
        accept_lang_a.starts_with("ja-JP,ja;q=0.9"),
        "expected calibrated Japanese Accept-Language, got: {accept_lang_a}"
    );
    let cookie_hdr_a2 = a_reqs[1].headers.get("cookie").unwrap();
    assert!(cookie_hdr_a2.contains("session_owner=alpha_jp"));
    assert!(!cookie_hdr_a2.contains("beta_de"));

    let accept_lang_b = b_reqs[0].headers.get("accept-language").unwrap();
    assert!(
        accept_lang_b.starts_with("de-DE,de;q=0.9"),
        "expected calibrated German Accept-Language, got: {accept_lang_b}"
    );
    let cookie_hdr_b2 = b_reqs[1].headers.get("cookie").unwrap();
    assert!(cookie_hdr_b2.contains("session_owner=beta_de"));
    assert!(!cookie_hdr_b2.contains("alpha_jp"));

    assert_eq!(manager.destroy_all(false).await, 2);
    assert_eq!(manager.active_count().await, 0);
}

#[tokio::test]
async fn geo_probe_falls_back_across_failing_endpoints_and_rejects_bad_proxy_auth() {
    let failing_500 = spawn_mock_json_server(500, r#"{"error":"internal"}"#.into()).await;
    let failing_provider =
        spawn_mock_json_server(200, r#"{"success":false,"message":"rate limited"}"#.into()).await;
    let good_uk = spawn_mock_json_server(
        200,
        r#"{"ip":"192.0.2.44","country":"GB","city":"London","loc":"51.5074,-0.1278","timezone":"Europe/London"}"#.into(),
    )
    .await;

    let client = HttpClient::new_isolated(&presets::chrome_148_linux(), None).unwrap();
    let cfg = GeoProbeConfig::with_endpoints(
        vec![
            format!("http://127.0.0.1:{failing_500}/geo"),
            format!("http://127.0.0.1:{failing_provider}/geo"),
            format!("http://127.0.0.1:{good_uk}/geo"),
        ],
        Duration::from_secs(3),
    );

    let geo = probe_geo(&client, &cfg)
        .await
        .expect("probe should fall back to third endpoint");
    assert_eq!(geo.ip, "192.0.2.44");
    assert_eq!(geo.country_code, "GB");
    assert_eq!(geo.timezone.as_deref(), Some("Europe/London"));

    // Verify wrong credentials on HTTP CONNECT (407) and SOCKS5 (auth denied)
    // fail cleanly and never bypass the proxy.
    let mut routes = HashMap::new();
    routes.insert("geo.auth.invalid:80".to_string(), good_uk);
    let (http_port, _) =
        spawn_http_connect_proxy(Some(("right".into(), "secret".into())), routes.clone()).await;
    let (socks_port, _) = spawn_socks5_proxy(Some(("right".into(), "secret".into())), routes).await;

    let bad_http_client = HttpClient::new_isolated(
        &presets::chrome_148_linux(),
        Some(&format!("http://right:wrong@127.0.0.1:{http_port}")),
    )
    .unwrap();
    let err_http = probe_geo(
        &bad_http_client,
        &GeoProbeConfig::single("http://geo.auth.invalid/geo"),
    )
    .await
    .expect_err("407 must fail geo probe");
    assert!(
        err_http.to_string().contains("407"),
        "expected 407 in error, got: {err_http}"
    );

    let bad_socks_client = HttpClient::new_isolated(
        &presets::chrome_148_linux(),
        Some(&format!("socks5://right:wrong@127.0.0.1:{socks_port}")),
    )
    .unwrap();
    let err_socks = probe_geo(
        &bad_socks_client,
        &GeoProbeConfig::single("http://geo.auth.invalid/geo"),
    )
    .await
    .expect_err("SOCKS5 auth failure must fail geo probe");
    assert!(
        err_socks.to_string().contains("SOCKS5 auth denied"),
        "expected SOCKS5 auth denied, got: {err_socks}"
    );
}

#[tokio::test]
async fn instance_manager_lifecycle_max_limit_and_profile_state_persistence() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "browser_oxide_inst_mgr_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let store = FsProfileStore::open(&tmp_dir).expect("open temp FsProfileStore");

    let cfg = ProfileConfig::from_stealth_profile("work-profile", presets::chrome_148_macos())
        .with_id("work-env-1");
    store.create(&cfg).expect("create profile in store");

    let html = r#"<!doctype html>
<html>
  <head><title>Lifecycle Page</title></head>
  <body>
    <p id="banner">Hello Lifecycle</p>
  </body>
</html>"#
        .to_string();
    let (target_port, reqs) = spawn_mock_target_server(Some("auth_tok=tok_v1".into()), html).await;
    let target_url = format!("http://127.0.0.1:{target_port}/app");

    // Enforce max_instances = 2.
    let manager = InstanceManager::with_fs_store(2, store.clone());

    let info1 = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("create bound instance 1");
    assert_eq!(info1.profile_id.as_deref(), Some("work-env-1"));

    let _info2 = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("ephemeral-2".into()),
            profile: Some(presets::chrome_148_linux()),
            ..Default::default()
        })
        .await
        .expect("create ephemeral instance 2");

    // 3rd concurrent instance must be rejected by max_instances=2.
    let err = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("overflow-3".into()),
            profile: Some(presets::chrome_148_windows()),
            ..Default::default()
        })
        .await
        .expect_err("3rd instance must hit MaxInstancesReached");
    assert!(
        matches!(err, HostError::MaxInstancesReached(2)),
        "expected MaxInstancesReached(2), got: {err:?}"
    );

    assert_eq!(manager.list_instances().await.len(), 2);

    // Navigate instance 1, verify content / query_text / evaluate, write localStorage.
    let snap = manager
        .navigate("env-1", &target_url, 1)
        .await
        .expect("navigate env-1");
    assert_eq!(snap.title, "Lifecycle Page");
    assert_eq!(
        manager
            .query_text("env-1", "#banner")
            .await
            .unwrap()
            .as_deref(),
        Some("Hello Lifecycle")
    );
    assert!(manager
        .content("env-1")
        .await
        .unwrap()
        .contains("Hello Lifecycle"));

    manager
        .evaluate("env-1", "localStorage.setItem('theme', 'dark-mode'); 'ok'")
        .await
        .unwrap();

    // Ephemeral instance cannot call save_state (not bound to a profile).
    let save_err = manager.save_state("ephemeral-2").await.unwrap_err();
    assert!(matches!(save_err, HostError::NoProfileBound));

    // Export and save state explicitly, then destroy with persist_state=true.
    let exported = manager.export_state("env-1").await.unwrap();
    assert!(
        exported
            .cookies
            .iter()
            .any(|c| c.name == "auth_tok" && c.value == "tok_v1"),
        "exported cookies should contain auth_tok: {:?}",
        exported.cookies
    );
    manager.save_state("env-1").await.unwrap();
    manager.destroy_instance("env-1", true).await.unwrap();
    assert_eq!(manager.active_count().await, 1);

    // Freed concurrency slot allows launching a fresh instance bound to the
    // SAME profile; verify persisted cookies + localStorage automatically restore!
    let _relaunch = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1-reborn".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("relaunch bound profile in freed slot");

    let _ = manager
        .navigate("env-1-reborn", &target_url, 1)
        .await
        .expect("navigate reborn instance");

    let restored_theme = manager
        .evaluate("env-1-reborn", "localStorage.getItem('theme')")
        .await
        .unwrap();
    assert_eq!(restored_theme, "dark-mode");

    // Verify the second HTTP request carried the restored `auth_tok=tok_v1` cookie.
    let all_reqs = reqs.lock().unwrap().clone();
    assert!(all_reqs.len() >= 2);
    let second_cookie = all_reqs[1]
        .headers
        .get("cookie")
        .cloned()
        .unwrap_or_default();
    assert!(
        second_cookie.contains("auth_tok=tok_v1"),
        "reborn instance should send persisted cookie on request, got: {second_cookie:?}"
    );

    // Test import_state on a running instance.
    let mut custom_state = PersistedState::default();
    custom_state.cookies.push(PersistedCookie {
        name: "imported_flag".into(),
        value: "yes".into(),
        domain: "127.0.0.1".into(),
        path: "/".into(),
        expires: None,
        secure: false,
        http_only: false,
        same_site: None,
        host_only: true,
    });
    manager
        .import_state("env-1-reborn", custom_state)
        .await
        .expect("import_state should succeed");
    let after_import = manager.export_state("env-1-reborn").await.unwrap();
    assert!(after_import
        .cookies
        .iter()
        .any(|c| c.name == "imported_flag" && c.value == "yes"));
    // Verify import_state kept the current origin's localStorage intact.
    assert_eq!(
        manager
            .evaluate("env-1-reborn", "localStorage.getItem('theme')")
            .await
            .unwrap(),
        "dark-mode"
    );

    // Verify localStorage.clear() persists cleanly across export, destroy, and
    // relaunch without resurrecting cleared entries from cached_state.
    manager
        .evaluate("env-1-reborn", "localStorage.clear(); 'cleared'")
        .await
        .unwrap();
    let after_clear = manager.export_state("env-1-reborn").await.unwrap();
    assert!(
        after_clear.local_storage.is_empty(),
        "cleared origin must not linger in exported local_storage: {:?}",
        after_clear.local_storage
    );
    manager
        .destroy_instance("env-1-reborn", true)
        .await
        .unwrap();

    let _after_clear_reborn = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("env-1-cleared".into()),
            profile_id: Some("work-env-1".into()),
            ..Default::default()
        })
        .await
        .expect("relaunch cleared profile");
    let _ = manager
        .navigate("env-1-cleared", &target_url, 1)
        .await
        .expect("navigate cleared instance");
    let cleared_val = manager
        .evaluate("env-1-cleared", "String(localStorage.getItem('theme'))")
        .await
        .unwrap();
    assert_eq!(
        cleared_val, "null",
        "cleared localStorage key must not resurrect after destroy & relaunch"
    );

    assert_eq!(manager.destroy_all(false).await, 2);
    assert_eq!(manager.active_count().await, 0);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
